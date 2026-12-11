/*
 * Isolated unit test for the synchronous host-X11 reply wait (C-167).
 *
 * No library, host loop or application is started.  The policy tests supply
 * every round's outcome directly.  The wait-path tests include the shipped
 * implementation and replace only its poll and pump callbacks, so an
 * interrupted round, a spuriously readable round and a real completion run
 * through the same loop, accounting and "mark broken" path as production.
 */
#include "host-x11.c"

#include <stdio.h>
#include <string.h>
#include <sys/socket.h>

static int checks_failed;

#define CHECK(condition, ...)                                                  \
    do {                                                                       \
        if (!(condition)) {                                                    \
            fprintf(stderr, "FAIL %s:%d: ", __FILE__, __LINE__);               \
            fprintf(stderr, __VA_ARGS__);                                      \
            fprintf(stderr, "\n");                                             \
            checks_failed++;                                                   \
        }                                                                      \
    } while (0)

static void report(const char *name)
{
    printf("%s %s\n", checks_failed == 0 ? "PASS" : "FAIL", name);
}

/* ------------------------------------------------------------ policy ---- */

/* A round with runnable library work is progress: it never consumes the empty
 * wait allowance, however many rounds it takes. */
static void policy__runnable_progress_never_consumes_stalls(void)
{
    struct host_wait_state state = host_wait_state_new(3, 8);
    for (unsigned round = 0; round < 8; round++) {
        CHECK(host_wait_step(&state, HOST_WAIT_OUTCOME_TIMEOUT, true) ==
                  HOST_WAIT_RETRY,
              "run round %u ended early", round);
        CHECK(state.stalls == 0u, "run round %u counted a stall", round);
    }
    CHECK(host_wait_step(&state, HOST_WAIT_OUTCOME_TIMEOUT, true) ==
              HOST_WAIT_ABANDON,
          "a run round past the bound continued");
    report("policy__runnable_progress_never_consumes_stalls");
}

/* An empty wait counts, and the stream ends when the allowance is spent. */
static void policy__empty_waits_end_at_the_attempt_bound(void)
{
    struct host_wait_state state = host_wait_state_new(3, 8);
    for (unsigned round = 0; round < 3; round++) {
        CHECK(host_wait_step(&state, HOST_WAIT_OUTCOME_TIMEOUT, false) ==
                  HOST_WAIT_RETRY,
              "empty round %u ended early", round);
    }
    CHECK(state.stalls == 3u, "empty stalls are %u", state.stalls);
    CHECK(host_wait_step(&state, HOST_WAIT_OUTCOME_TIMEOUT, false) ==
              HOST_WAIT_ABANDON,
          "an empty round past the allowance continued");
    report("policy__empty_waits_end_at_the_attempt_bound");
}

/* Interrupted and spuriously readable rounds are not empty waits, but every
 * one of them still counts against the absolute bound. */
static void policy__interrupted_and_ready_rounds_are_bounded(void)
{
    const char *names[] = {"interrupted", "ready"};
    const enum host_wait_outcome outcomes[] = {HOST_WAIT_OUTCOME_INTERRUPTED,
                                               HOST_WAIT_OUTCOME_READY};
    for (unsigned kind = 0; kind < 2; kind++) {
        struct host_wait_state state = host_wait_state_new(3, 8);
        for (unsigned round = 0; round < 8; round++) {
            CHECK(host_wait_step(&state, outcomes[kind], false) ==
                      HOST_WAIT_RETRY,
                  "%s round %u ended early", names[kind], round);
            CHECK(state.stalls == 0u, "%s round %u counted a stall",
                  names[kind], round);
        }
        CHECK(host_wait_step(&state, outcomes[kind], false) ==
                  HOST_WAIT_ABANDON,
              "a %s round past the bound continued", names[kind]);
    }
    report("policy__interrupted_and_ready_rounds_are_bounded");
}

/* Accumulated empty waits are forgiven once a round makes progress. */
static void policy__progress_resets_accumulated_stalls(void)
{
    struct host_wait_state state = host_wait_state_new(3, 100);
    for (unsigned round = 0; round < 3; round++) {
        CHECK(host_wait_step(&state, HOST_WAIT_OUTCOME_TIMEOUT, false) ==
                  HOST_WAIT_RETRY,
              "idle round %u ended early", round);
    }
    CHECK(host_wait_step(&state, HOST_WAIT_OUTCOME_TIMEOUT, true) ==
              HOST_WAIT_RETRY,
          "a progress round after a full allowance ended");
    CHECK(state.stalls == 0u, "a progress round kept %u stalls", state.stalls);
    for (unsigned round = 0; round < 3; round++) {
        CHECK(host_wait_step(&state, HOST_WAIT_OUTCOME_TIMEOUT, false) ==
                  HOST_WAIT_RETRY,
              "post-progress idle round %u ended early", round);
    }
    CHECK(host_wait_step(&state, HOST_WAIT_OUTCOME_TIMEOUT, false) ==
              HOST_WAIT_ABANDON,
          "the restarted allowance did not end");
    report("policy__progress_resets_accumulated_stalls");
}

/* ------------------------------------------------------ the wait path --- */

struct stub_rounds {
    int verdict;
    int saved_errno;
    bool runnable;
    unsigned calls;
};

static int stub_poll(void *context, int timeout_ms)
{
    struct stub_rounds *stub = context;
    (void)timeout_ms;
    if (++stub->calls > HOST_WAIT_ROUNDS + 16u) {
        fprintf(stderr,
                "FAIL: the wait path kept running after %u rounds\n",
                stub->calls);
        exit(1);
    }
    errno = stub->saved_errno;
    return stub->verdict;
}

static bool stub_pump(void *context)
{
    return ((struct stub_rounds *)context)->runnable;
}

static void empty_stream(int *read_end, int *write_end)
{
    int pair[2];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, pair) != 0) {
        perror("socketpair");
        exit(1);
    }
    int flags = fcntl(pair[0], F_GETFL, 0);
    if (flags < 0 || fcntl(pair[0], F_SETFL, flags | O_NONBLOCK) < 0) {
        perror("fcntl");
        exit(1);
    }
    *read_end = pair[0];
    *write_end = pair[1];
}

/* Run the shipped wait path with controlled rounds and an empty stream. */
static void run_stub_path(struct stub_rounds *stub, bool expected,
                          unsigned expected_calls, const char *name)
{
    int read_end = -1;
    int write_end = -1;
    empty_stream(&read_end, &write_end);
    struct host_x11 x11;
    memset(&x11, 0, sizeof(x11));
    x11.fd = read_end;
    struct host_x11_wait_io io = {
        .context = stub,
        .poll_round = stub_poll,
        .pump = stub_pump,
    };
    uint8_t buffer[4];
    bool result = read_full_io(&x11, buffer, sizeof(buffer), &io);
    CHECK(result == expected, "%s: returned %d", name, (int)result);
    CHECK(x11.broken == !expected, "%s: broken is %d after the wait", name,
          (int)x11.broken);
    CHECK(stub->calls == expected_calls, "%s: made %u rounds, expected %u",
          name, stub->calls, expected_calls);
    close(read_end);
    close(write_end);
}

/* An interrupted wait cannot bypass the round bound. */
static void wait_path__interrupted_rounds_end_at_the_round_bound(void)
{
    struct stub_rounds stub = {
        .verdict = -1,
        .saved_errno = EINTR,
        .runnable = false,
    };
    run_stub_path(&stub, false, HOST_WAIT_ROUNDS + 1,
                  "interrupted rounds");
    report("wait_path__interrupted_rounds_end_at_the_round_bound");
}

/* A spuriously readable descriptor cannot bypass the round bound either. */
static void wait_path__ready_without_bytes_ends_at_the_round_bound(void)
{
    struct stub_rounds stub = {
        .verdict = 1,
        .saved_errno = 0,
        .runnable = false,
    };
    run_stub_path(&stub, false, HOST_WAIT_ROUNDS + 1,
                  "readiness without bytes");
    report("wait_path__ready_without_bytes_ends_at_the_round_bound");
}

/* An empty wait still ends at the stall allowance, not the round bound. */
static void wait_path__empty_waits_end_at_the_stall_bound(void)
{
    struct stub_rounds stub = {
        .verdict = 0,
        .saved_errno = 0,
        .runnable = false,
    };
    run_stub_path(&stub, false, HOST_WAIT_ATTEMPTS + 1, "empty waits");
    report("wait_path__empty_waits_end_at_the_stall_bound");
}

/* Endless runnable progress is bounded by the round bound as well. */
static void wait_path__endless_progress_ends_at_the_round_bound(void)
{
    struct stub_rounds stub = {
        .verdict = 0,
        .saved_errno = 0,
        .runnable = true,
    };
    run_stub_path(&stub, false, HOST_WAIT_ROUNDS + 1, "endless progress");
    report("wait_path__endless_progress_ends_at_the_round_bound");
}

/* A readable stream that delivers the requested bytes still completes. */
static void wait_path__delivered_bytes_complete_the_read(void)
{
    int read_end = -1;
    int write_end = -1;
    empty_stream(&read_end, &write_end);
    const uint8_t payload[4] = {0xA1, 0xB2, 0xC3, 0xD4};
    CHECK(write(write_end, payload, sizeof(payload)) == (ssize_t)sizeof(payload),
          "seeding the stream failed");
    struct host_x11 x11;
    memset(&x11, 0, sizeof(x11));
    x11.fd = read_end;
    struct stub_rounds stub = {.verdict = 1, .saved_errno = 0, .runnable = false};
    struct host_x11_wait_io io = {
        .context = &stub,
        .poll_round = stub_poll,
        .pump = stub_pump,
    };
    uint8_t buffer[4];
    CHECK(read_full_io(&x11, buffer, sizeof(buffer), &io), "the read failed");
    CHECK(!x11.broken, "a completed read marked the stream broken");
    CHECK(memcmp(buffer, payload, sizeof(payload)) == 0,
          "the read returned different bytes");
    CHECK(stub.calls == 0u, "a completed read polled %u times", stub.calls);
    close(read_end);
    close(write_end);
    report("wait_path__delivered_bytes_complete_the_read");
}

int main(void)
{
    policy__runnable_progress_never_consumes_stalls();
    policy__empty_waits_end_at_the_attempt_bound();
    policy__interrupted_and_ready_rounds_are_bounded();
    policy__progress_resets_accumulated_stalls();
    wait_path__interrupted_rounds_end_at_the_round_bound();
    wait_path__ready_without_bytes_ends_at_the_round_bound();
    wait_path__empty_waits_end_at_the_stall_bound();
    wait_path__endless_progress_ends_at_the_round_bound();
    wait_path__delivered_bytes_complete_the_read();
    if (checks_failed != 0) {
        fprintf(stderr, "%d checks failed\n", checks_failed);
        return 1;
    }
    return 0;
}
