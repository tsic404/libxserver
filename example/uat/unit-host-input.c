/*
 * Isolated unit tests for host scroll quantization and wheel normalization.
 *
 * The midpoint cases catch round-half-away and truncation: both pass on
 * binary-exact 1/4-tick samples but disagree at ties and non-dyadic inputs.
 */
#include "host-input-quantize.h"

#include <inttypes.h>
#include <stdio.h>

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

static void quantize__rounds_nearest_with_ties_to_even(void) {
    const double step = (double)HOST_INPUT_SCROLL_UNIT;
    CHECK(host_input_quantize_ticks(0.1) == INT64_C(429496730),
          "0.1 tick did not round to 429496730");
    CHECK(host_input_quantize_ticks(-0.1) == INT64_C(-429496730),
          "-0.1 tick did not round to -429496730");
    CHECK(host_input_quantize_ticks(1.5 / step) == 2,
          "1.5 midpoint did not round to even 2");
    CHECK(host_input_quantize_ticks(2.5 / step) == 2,
          "2.5 midpoint did not round to even 2");
    CHECK(host_input_quantize_ticks(-1.5 / step) == -2,
          "-1.5 midpoint did not round to even -2");
    CHECK(host_input_quantize_ticks(-2.5 / step) == -2,
          "-2.5 midpoint did not round to even -2");
    CHECK(host_input_quantize_ticks(0.0) == 0, "zero did not produce zero");
    CHECK(host_input_quantize_ticks(NAN) == 0, "NaN was not rejected");
    CHECK(host_input_quantize_ticks(INFINITY) == 0,
          "infinity was not rejected");
    report("quantize__rounds_nearest_with_ties_to_even");
}

static void axis__prefers_discrete_steps_over_displacement(void) {
    CHECK(host_input_axis_ticks(0.1, 120) == 1.0,
          "wheel step 120 with displacement 0.1 did not yield 1 tick");
    CHECK(host_input_axis_ticks(-0.1, -120) == -1.0,
          "negative wheel step did not yield -1 tick");
    CHECK(host_input_axis_ticks(0.25, 0) == 0.25,
          "smooth axis displacement was not used directly");
    CHECK(host_input_axis_ticks(0.75, 240) == 2.0,
          "multi-step wheel event did not yield 2 ticks");
    report("axis__prefers_discrete_steps_over_displacement");
}

int main(void) {
    quantize__rounds_nearest_with_ties_to_even();
    axis__prefers_discrete_steps_over_displacement();
    if (checks_failed != 0) {
        fprintf(stderr, "%d checks failed\n", checks_failed);
        return 1;
    }
    return 0;
}
