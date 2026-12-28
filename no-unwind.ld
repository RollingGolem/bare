/* Panics abort, so unwind tables are dead weight. */
SECTIONS { /DISCARD/ : { *(.eh_frame .eh_frame.* .gcc_except_table .gcc_except_table.*) } } INSERT BEFORE .text;

/* Bounds for the static PIE entry point. Only packed relative relocations are supported. */
HIDDEN(__bare_relr = ADDR(.relr.dyn));
HIDDEN(__bare_relr_end = ADDR(.relr.dyn) + SIZEOF(.relr.dyn));
HIDDEN(__bare_ro = ADDR(.data.rel.ro));
HIDDEN(__bare_rw = ADDR(.data));
HIDDEN(__bare_end = ADDR(.data) + SIZEOF(.data));
ASSERT(SIZEOF(.rela.dyn) == 0, "unexpected non-RELR relocation")
ASSERT(__bare_rw % 4096 == 0 && ADDR(.got) + SIZEOF(.got) <= __bare_rw, "writable data shares the RELRO page")
ASSERT(SIZEOF(.relr.dyn) > 0 && __bare_ro % 8 == 0, "missing or misaligned static PIE relocation area")
ASSERT(__bare_ro <= ADDR(.got) && __bare_ro <= ADDR(.dynamic) && ADDR(.dynamic) + SIZEOF(.dynamic) <= __bare_rw, "unprotected dynamic metadata")
