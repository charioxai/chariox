// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//
// Chooses the processor part of the speech library at run time: the fastest one this computer can run, else the plain one, which
// every computer of this architecture runs. See speech-processors.cmake.

// Everywhere else in this library the name leads here (speech-processors.cmake); here it is the plain part itself.
#undef ggml_backend_cpu_reg
#include "ggml-cpu.h"

struct processor {
    const char * name;
    ggml_backend_reg_t (*reg)(void);
};

// __builtin_cpu_supports also asks whether the operating system keeps the wide registers.
#ifdef SPEECH_AVX512BF16
ggml_backend_reg_t speech_avx512bf16__ggml_backend_cpu_reg(void);
ggml_backend_reg_t speech_avx512__ggml_backend_cpu_reg(void);
ggml_backend_reg_t speech_avxvnni__ggml_backend_cpu_reg(void);
ggml_backend_reg_t speech_avx2__ggml_backend_cpu_reg(void);
ggml_backend_reg_t speech_sse42__ggml_backend_cpu_reg(void);
#endif

static struct processor choose(void) {
#ifdef SPEECH_AVX512BF16
    __builtin_cpu_init();
    const int avx2 = __builtin_cpu_supports("sse4.2") && __builtin_cpu_supports("avx") && __builtin_cpu_supports("avx2")
        && __builtin_cpu_supports("bmi2") && __builtin_cpu_supports("fma") && __builtin_cpu_supports("f16c");
    const int avx512 = avx2 && __builtin_cpu_supports("avx512f") && __builtin_cpu_supports("avx512cd") && __builtin_cpu_supports("avx512vl")
        && __builtin_cpu_supports("avx512dq") && __builtin_cpu_supports("avx512bw") && __builtin_cpu_supports("avx512vbmi")
        && __builtin_cpu_supports("avx512vnni");
    if (avx512 && __builtin_cpu_supports("avx512bf16")) {
        return (struct processor) { "avx512bf16", speech_avx512bf16__ggml_backend_cpu_reg };
    }
    if (avx512) {
        return (struct processor) { "avx512", speech_avx512__ggml_backend_cpu_reg };
    }
    if (avx2 && __builtin_cpu_supports("avxvnni")) {
        return (struct processor) { "avxvnni", speech_avxvnni__ggml_backend_cpu_reg };
    }
    if (avx2) {
        return (struct processor) { "avx2", speech_avx2__ggml_backend_cpu_reg };
    }
    if (__builtin_cpu_supports("sse4.2")) {
        return (struct processor) { "sse42", speech_sse42__ggml_backend_cpu_reg };
    }
#endif
    return (struct processor) { "plain", ggml_backend_cpu_reg };
}

// The name of the part this computer gets. The kernel asks for it, so a build without this file does not link.
const char * speech_processor_name(void) {
    return choose().name;
}

ggml_backend_reg_t speech_processor_reg(void) {
    return choose().reg();
}
