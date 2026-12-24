# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
#
# Joins the objects of one processor variant into OUTPUT. Every name defined in it gets the prefix speech_<VARIANT>__ and stays inside,
# except the one entry the chooser calls.

function(run)
    execute_process(COMMAND ${ARGN} RESULT_VARIABLE result OUTPUT_VARIABLE out ERROR_VARIABLE err)
    if (NOT result EQUAL 0)
        message(FATAL_ERROR "speech variant ${VARIANT}: ${ARGN}\n${out}${err}")
    endif()
    set(out "${out}" PARENT_SCOPE)
endfunction()

set(prefix speech_${VARIANT}__)
# Without groups: the linker keeps one group per name in the whole program, and it could be another variant's.
run(${LD} -r --force-group-allocation -o ${OUTPUT}.joined ${OBJECTS})

run(${OBJDUMP} -h ${OUTPUT}.joined)
if (out MATCHES "\\.(init_array|ctors|preinit_array)")
    message(FATAL_ERROR "speech variant ${VARIANT} runs code when the program starts, before the processor is known")
endif()

run(${NM} --defined-only -P ${OUTPUT}.joined)
string(REGEX MATCHALL "[^\n]+" lines "${out}")
set(names "")
foreach (line ${lines})
    string(REGEX REPLACE " .*" "" name "${line}")
    list(APPEND names "${name}")
endforeach()
list(REMOVE_DUPLICATES names)
list(FIND names ggml_backend_cpu_reg entry)
if (entry EQUAL -1)
    message(FATAL_ERROR "speech variant ${VARIANT} has no ggml_backend_cpu_reg")
endif()
set(map "")
foreach (name ${names})
    string(APPEND map "${name} ${prefix}${name}\n")
endforeach()
file(WRITE ${OUTPUT}.names "${map}")
run(${OBJCOPY} --redefine-syms=${OUTPUT}.names ${OUTPUT}.joined ${OUTPUT}.renamed)
run(${OBJCOPY} --keep-global-symbol=${prefix}ggml_backend_cpu_reg ${OUTPUT}.renamed ${OUTPUT})
file(REMOVE ${OUTPUT}.joined ${OUTPUT}.renamed ${OUTPUT}.names)
