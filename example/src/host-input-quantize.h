/*
 * Host scroll input normalization and fixed-point quantization.
 *
 * A Wayland axis event carries a continuous displacement and, for wheels, a
 * discrete step count in 1/120 units.  The host converts the event to ticks
 * once and quantizes the 32.32 value once; the library integrates the exact
 * integer delta without re-rounding.
 */
#ifndef XSV_HOST_INPUT_QUANTIZE_H
#define XSV_HOST_INPUT_QUANTIZE_H

#include <math.h>
#include <stdint.h>

#define HOST_INPUT_PROFILE_BIT (UINT64_C(1) << 6)
#define HOST_INPUT_SCROLL_UNIT (INT64_C(1) << 32)
#define HOST_INPUT_SCROLL_MAX (INT64_C(16) << 32)
#define HOST_INPUT_WHEEL_STEP 120

/* Convert a Wayland axis event to unquantized ticks.  Discrete wheel steps
 * take precedence over the continuous displacement; smooth/touchpad axes
 * without discrete information use the displacement directly. */
static inline double host_input_axis_ticks(double delta, int32_t delta_discrete) {
    if (delta_discrete != 0) {
        return (double)delta_discrete / (double)HOST_INPUT_WHEEL_STEP;
    }
    return delta;
}

/* Quantize an unquantized tick count once, nearest integer with ties to even
 * (C-X05-ROUTE).  Non-finite values and exact zero produce no record. */
static inline int64_t host_input_quantize_ticks(double ticks) {
    if (!isfinite(ticks) || ticks == 0.0) {
        return 0;
    }
    double scaled = ticks * (double)HOST_INPUT_SCROLL_UNIT;
    if (scaled >= 9223372036854775808.0) {
        return INT64_MAX;
    }
    if (scaled <= -9223372036854775808.0) {
        return INT64_MIN;
    }
    return (int64_t)nearbyint(scaled);
}

#endif /* XSV_HOST_INPUT_QUANTIZE_H */
