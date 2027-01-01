/* File identification and optional update/signature fields used by
   AppImage tooling, matching the upstream Type 2 data_sections.ld. */
SECTIONS {
  .appimage 0x400 : { BYTE(0x41); BYTE(0x49); BYTE(0x02); }
  .static   0x800 : { BYTE(0x73); BYTE(0x74); BYTE(0x61); BYTE(0x74); BYTE(0x69); BYTE(0x63); }
}
INSERT BEFORE .dynsym;

SECTIONS {
  .digest_md5 : { . += 15; BYTE(0); }
  .upd_info   : { . += 1023; BYTE(0); }
  .sha256_sig : { . += 1023; BYTE(0); }
  .sig_key    : { . += 8191; BYTE(0); }
}
INSERT AFTER .rodata;
