/* The LLVM coverage sections of an instrumented program, added to `user_mode_runtime`'s link.ld.
 *
 * Unnamed, the linker puts them after .bss, and the `data` segment then has no zero-fill tail. Each
 * keeps an output section of its own name, because the linker defines the `__start_` and `__stop_`
 * symbols minicov reads only for those; folded into .data, every profile would be empty.
 *
 * Remove this file when nife's pin of `user_mode_runtime` holds 5b380b9 (nifeos/nife#5484), whose
 * link.ld places the same sections. */
SECTIONS
{
    __llvm_prf_names : ALIGN(8) { *(__llvm_prf_names) } :rodata
}
INSERT AFTER .note.nife;

/* ALIGN(4096), since the linker drops an empty .data and its alignment with it. */
SECTIONS
{
    __llvm_prf_data : ALIGN(4096) { *(__llvm_prf_data) } :data
    __llvm_prf_cnts : ALIGN(8) { *(__llvm_prf_cnts) } :data
}
INSERT BEFORE .bss;
