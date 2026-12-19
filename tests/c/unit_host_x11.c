/*
 * Isolated unit tests for the host-X11 reply framing (C-166, C-167).
 *
 * The shipped connection is compiled directly with a socketpair carrying
 * hand-built messages, so nothing else in the host loop is needed to check
 * that a synthetic event's sequence bytes are never mistaken for trailing
 * reply length, that real replies and GenericEvents do carry trailing units,
 * and that errors stay available for the request builder.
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

static int reported_failed;

static void report(const char *name) {
    printf("%s %s\n", checks_failed == reported_failed ? "PASS" : "FAIL",
           name);
    reported_failed = checks_failed;
}

struct stream {
    int read_end;
    int write_end;
};

static struct stream test_stream_open(void) {
    struct stream stream = {.read_end = -1, .write_end = -1};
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
    stream.read_end = pair[0];
    stream.write_end = pair[1];
    return stream;
}

static void test_stream_close(struct stream *stream) {
    close(stream->read_end);
    close(stream->write_end);
}

static void test_stream_seed(const struct stream *stream, const uint8_t *bytes, size_t length) {
    ssize_t wrote = write(stream->write_end, bytes, length);
    CHECK(wrote == (ssize_t)length, "could not seed %zu bytes (wrote %zd)",
          length, wrote);
}

static size_t build_header(uint8_t *out, uint8_t kind, uint16_t sequence,
                           uint32_t extra_units) {
    memset(out, 0, 32);
    out[0] = kind;
    host_x11_put16(out + 2, sequence);
    host_x11_put32(out + 4, extra_units);
    return 32;
}

static size_t build_reply(uint8_t *out, uint16_t sequence, uint32_t extra_units,
                          uint8_t fill) {
    size_t length = build_header(out, 1, sequence, extra_units);
    memset(out + 32, fill, (size_t)extra_units * 4u);
    return length + (size_t)extra_units * 4u;
}

static void await_reply__synthetic_event_does_not_carry_trailing_length(void) {
    struct stream stream = test_stream_open();
    uint8_t bytes[64];
    size_t used = build_header(bytes, (uint8_t)(0x80u | 2u), 1,
                               0x4000u);
    /* The synthetic event's bytes 4..7 are sequence/aux data.  A reader
     * that treated the high-bit event as a length-bearing reply would try
     * to read 64 KiB and fail instead of reaching the real reply. */
    used += build_reply(bytes + used, 1, 0, 0xAA);
    test_stream_seed(&stream, bytes, used);

    struct host_x11 x11;
    memset(&x11, 0, sizeof(x11));
    x11.fd = stream.read_end;
    uint8_t reply[64];
    size_t length = 0;
    CHECK(host_x11_await_reply(&x11, 1, reply, sizeof(reply), &length),
          "the reply after a synthetic event was not read");
    CHECK(!x11.broken, "a synthetic event marked the stream broken");
    CHECK(length == 32u, "reply length is %zu, want 32", length);
    CHECK(reply[0] == 1u && host_x11_get16(reply + 2) == 1u,
          "the reply after the synthetic event did not match sequence 1");
    test_stream_close(&stream);
    report("await_reply__synthetic_event_does_not_carry_trailing_length");
}

static void await_reply__reply_reads_trailing_units(void) {
    struct stream stream = test_stream_open();
    uint8_t bytes[128];
    size_t used = build_reply(bytes, 5, 2, 0x5A);
    test_stream_seed(&stream, bytes, used);

    struct host_x11 x11;
    memset(&x11, 0, sizeof(x11));
    x11.fd = stream.read_end;
    uint8_t reply[64];
    size_t length = 0;
    CHECK(host_x11_await_reply(&x11, 5, reply, sizeof(reply), &length),
          "a reply with trailing units was not read");
    CHECK(length == 40u, "reply length is %zu, want 40", length);
    CHECK(reply[32] == 0x5A && reply[39] == 0x5A,
          "trailing reply units were not copied");
    test_stream_close(&stream);

    /* A reply larger than the caller's buffer is a protocol error. */
    stream = test_stream_open();
    used = build_reply(bytes, 6, 2, 0x5A);
    test_stream_seed(&stream, bytes, used);
    memset(&x11, 0, sizeof(x11));
    x11.fd = stream.read_end;
    CHECK(!host_x11_await_reply(&x11, 6, reply, 20, &length),
          "an oversized reply was accepted");
    CHECK(x11.broken, "an oversized reply did not mark the stream broken");
    test_stream_close(&stream);
    report("await_reply__reply_reads_trailing_units");
}

static void await_reply__generic_event_reads_trailing_units(void) {
    struct stream stream = test_stream_open();
    uint8_t bytes[96];
    size_t used = build_header(bytes, 35, 0, 1);
    bytes[32] = 0x7E;
    bytes[33] = 0x7F;
    bytes[34] = 0x80;
    bytes[35] = 0x81;
    used += 4u;
    used += build_reply(bytes + used, 7, 0, 0x11);
    test_stream_seed(&stream, bytes, used);

    struct host_x11 x11;
    memset(&x11, 0, sizeof(x11));
    x11.fd = stream.read_end;
    uint8_t reply[64];
    size_t length = 0;
    CHECK(host_x11_await_reply(&x11, 7, reply, sizeof(reply), &length),
          "the reply after a GenericEvent was not read");
    CHECK(length == 32u, "reply length is %zu, want 32", length);
    test_stream_close(&stream);
    report("await_reply__generic_event_reads_trailing_units");
}

static void await_reply__skips_other_sequences_and_records_errors(void) {
    struct stream stream = test_stream_open();
    uint8_t bytes[160];
    size_t used = build_reply(bytes, 4, 0, 0x22);
    used += build_reply(bytes + used, 9, 0, 0x33);
    test_stream_seed(&stream, bytes, used);

    struct host_x11 x11;
    memset(&x11, 0, sizeof(x11));
    x11.fd = stream.read_end;
    uint8_t reply[64];
    size_t length = 0;
    CHECK(host_x11_await_reply(&x11, 9, reply, sizeof(reply), &length),
          "a reply after an earlier sequence was not read");
    CHECK(length == 32u && reply[0] == 1u &&
              host_x11_get16(reply + 2) == 9u,
          "the matching reply was not returned");
    test_stream_close(&stream);

    stream = test_stream_open();
    used = build_header(bytes, 0, 3, 0);
    bytes[1] = 10; /* BadAccess */
    test_stream_seed(&stream, bytes, used);
    memset(&x11, 0, sizeof(x11));
    x11.fd = stream.read_end;
    CHECK(!host_x11_await_reply(&x11, 3, reply, sizeof(reply), &length),
          "an X error was treated as a reply");
    CHECK(!x11.broken, "a protocol error marked the stream broken");
    CHECK(host_x11_take_error(&x11) == 10u,
          "the X error code was not preserved");
    CHECK(host_x11_take_error(&x11) == 0u,
          "the X error code was not cleared after take");
    test_stream_close(&stream);
    report("await_reply__skips_other_sequences_and_records_errors");
}

int main(void) {
    await_reply__synthetic_event_does_not_carry_trailing_length();
    await_reply__reply_reads_trailing_units();
    await_reply__generic_event_reads_trailing_units();
    await_reply__skips_other_sequences_and_records_errors();
    if (checks_failed != 0) {
        fprintf(stderr, "%d checks failed\n", checks_failed);
        return 1;
    }
    return 0;
}
