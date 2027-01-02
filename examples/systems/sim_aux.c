#include <stddef.h>
#include <stdint.h>

float wind_bias(const float *vx, int64_t len) {
    if (!vx || len <= 0) return 0.0f;
    return vx[0] * 0.01f;
}
