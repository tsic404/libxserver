/*
 * Retry budget for a synchronous host-X11 round trip (C-167).
 *
 * A blocking request/reply must keep driving the library while it waits, but
 * it must not confuse a legal request backlog with a dead peer: a round in
 * which the library still has runnable work is progress and does not consume
 * the stall allowance.  Only a real empty wait — the poll timed out and no
 * work was runnable — counts, while every round that ran the library counts
 * against an absolute bound, including interrupted and spuriously readable
 * rounds.  Without that second bound an interrupted or always-ready peer
 * could keep the synchronous call inside the host loop forever.
 *
 * The policy is pure: the caller supplies each round's outcome, so its
 * boundaries can be checked without a library, socket or host loop.
 */
#ifndef XSV_HOST_WAIT_H
#define XSV_HOST_WAIT_H

#include <stdbool.h>

/* Empty waits before the stream is abandoned. */
#define HOST_WAIT_ATTEMPTS 300u
/* Absolute bound on rounds that ran the library, progress or not. */
#define HOST_WAIT_ROUNDS 65536u
/* Sleep between rounds that have no runnable work to advance. */
#define HOST_WAIT_POLL_MS 25

/* What one wait round reported, independent of whether bytes arrived. */
enum host_wait_outcome {
    /* poll reported the descriptor readable. */
    HOST_WAIT_OUTCOME_READY = 0,
    /* poll timed out with no readiness. */
    HOST_WAIT_OUTCOME_TIMEOUT = 1,
    /* poll was interrupted by a signal. */
    HOST_WAIT_OUTCOME_INTERRUPTED = 2
};

struct host_wait_state {
    unsigned stalls;
    unsigned rounds;
    unsigned attempts;
    unsigned round_limit;
};

enum host_wait_verdict {
    /* Wait again; the round made progress or still has budget left. */
    HOST_WAIT_RETRY = 0,
    /* The stream is unusable; stop waiting and mark it broken. */
    HOST_WAIT_ABANDON = 1
};

static inline struct host_wait_state host_wait_state_new(unsigned attempts,
                                                         unsigned round_limit)
{
    struct host_wait_state state;
    state.stalls = 0;
    state.rounds = 0;
    state.attempts = attempts;
    state.round_limit = round_limit;
    return state;
}

/*
 * Account one round that ran the library.  `runnable` says whether the pump
 * still had library work after that round.  Every round counts against the
 * absolute bound; only an empty wait consumes the stall allowance.
 */
static inline enum host_wait_verdict host_wait_step(struct host_wait_state *state,
                                                    enum host_wait_outcome outcome,
                                                    bool runnable)
{
    if (++state->rounds > state->round_limit) {
        return HOST_WAIT_ABANDON;
    }
    if (runnable) {
        state->stalls = 0;
        return HOST_WAIT_RETRY;
    }
    if (outcome == HOST_WAIT_OUTCOME_TIMEOUT &&
        ++state->stalls > state->attempts) {
        return HOST_WAIT_ABANDON;
    }
    return HOST_WAIT_RETRY;
}

#endif /* XSV_HOST_WAIT_H */
