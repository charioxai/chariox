# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
#
# Puts several builds of the speech library's processor part (ggml-cpu) into one static library. .cargo/config.toml names this file;
# CMake includes it right after ggml's project() line.
#
# ggml can choose a processor part at run time only among separate shared libraries, and the kernel is one file. So each variant is
# compiled here from the same sources with its own instructions, joined into one object whose names all start with
# speech_<variant>__ (join-variant.cmake), and added to libggml.a. speech-processors.c takes the best one this computer can run.
# The names keep the variants apart from each other and from the rest of the kernel: the linker would otherwise take any one copy of
# a shared C++ template, also one with instructions this computer does not have.

set(SPEECH_DIR ${CMAKE_CURRENT_LIST_DIR})

function(speech_add_processors)
    target_sources(ggml PRIVATE ${SPEECH_DIR}/speech-processors.c)
    # ggml's list of backends asks for the processor part by this one name; now it asks the chooser.
    target_compile_definitions(ggml PRIVATE ggml_backend_cpu_reg=speech_processor_reg)
    if (NOT (CMAKE_SYSTEM_NAME STREQUAL "Linux" AND CMAKE_SYSTEM_PROCESSOR MATCHES "^(x86_64|AMD64|amd64)$"))
        return()
    endif()
    set(avx2 -msse4.2 -mavx -mavx2 -mbmi2 -mfma -mf16c)
    set(avx512 ${avx2} -mavx512f -mavx512cd -mavx512vl -mavx512dq -mavx512bw -mavx512vbmi -mavx512vnni)
    set(flags_sse42 -msse4.2)
    set(flags_avx2 ${avx2})
    set(flags_avxvnni ${avx2} -mavxvnni)
    set(flags_avx512 ${avx512})
    set(flags_avx512bf16 ${avx512} -mavx512bf16)
    set(variants sse42 avx2 avxvnni avx512 avx512bf16)

    get_target_property(source_dir ggml-cpu SOURCE_DIR)
    get_target_property(sources ggml-cpu SOURCES)
    # What the library sets for its folder (such as _GNU_SOURCE) and for this one part of it.
    foreach (kind DEFINITIONS OPTIONS)
        get_directory_property(folder DIRECTORY ${source_dir} COMPILE_${kind})
        get_target_property(part ggml-cpu COMPILE_${kind})
        set(${kind} ${folder})
        if (part)
            list(APPEND ${kind} ${part})
        endif()
        list(REMOVE_DUPLICATES ${kind})
    endforeach()
    # The plain library must be plain: a processor option here would reach every computer.
    if (OPTIONS MATCHES "-m(arch|avx|sse|fma|f16c|bmi)")
        message(FATAL_ERROR "ggml-cpu is compiled for a certain processor (${OPTIONS}); see .cargo/config.toml")
    endif()
    set(files "")
    foreach (source ${sources})
        if (source MATCHES "\\.(c|cpp)$")
            get_filename_component(source ${source} ABSOLUTE BASE_DIR ${source_dir})
            list(APPEND files ${source})
        endif()
    endforeach()

    set(joined "")
    foreach (variant ${variants})
        add_library(speech-${variant} OBJECT ${files})
        target_compile_features(speech-${variant} PRIVATE c_std_11 cxx_std_17)
        target_compile_definitions(speech-${variant} PRIVATE ${DEFINITIONS})
        target_compile_options(speech-${variant} PRIVATE ${OPTIONS} ${flags_${variant}} $<$<COMPILE_LANG_AND_ID:CXX,GNU>:-fno-gnu-unique>)
        target_include_directories(speech-${variant} PRIVATE ${source_dir} ${source_dir}/ggml-cpu ${source_dir}/../include)
        set_target_properties(speech-${variant} PROPERTIES POSITION_INDEPENDENT_CODE ON)
        set(object ${CMAKE_CURRENT_BINARY_DIR}/speech-${variant}.o)
        add_custom_command(OUTPUT ${object}
            COMMAND ${CMAKE_COMMAND} -DVARIANT=${variant} -DOUTPUT=${object} "-DOBJECTS=$<TARGET_OBJECTS:speech-${variant}>"
                -DLD=${CMAKE_LINKER} -DNM=${CMAKE_NM} -DOBJCOPY=${CMAKE_OBJCOPY} -DOBJDUMP=${CMAKE_OBJDUMP} -P ${SPEECH_DIR}/join-variant.cmake
            DEPENDS speech-${variant} $<TARGET_OBJECTS:speech-${variant}> ${SPEECH_DIR}/join-variant.cmake VERBATIM)
        list(APPEND joined ${object})
        string(TOUPPER ${variant} upper)
        target_compile_definitions(ggml PRIVATE SPEECH_${upper})
    endforeach()
    # Added after ggml is there and before anything is installed: "install" builds every ALL target first.
    add_custom_target(speech-processors ALL COMMAND ${CMAKE_AR} r $<TARGET_FILE:ggml> ${joined} DEPENDS ${joined} VERBATIM)
    add_dependencies(speech-processors ggml)
endfunction()

# The targets exist once the whole ggml folder has been read.
cmake_language(DEFER CALL speech_add_processors)
