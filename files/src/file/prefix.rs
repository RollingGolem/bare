// Some binary formats look like ordinary or NUL-padded text.
// Keep the fixed-width prefixes sorted for binary search.
pub(super) fn ambiguous(s: &[u8]) -> bool {
    if matches!(s, [b'P', b'A', b'0'..=b'9', ..] | [b'S', b'P', b'0'..=b'9', ..] | [b'5', b'\n', b'A'..=b'Z' | b't', ..]) { return true; }
    if s.starts_with(b"This is ") && [b"TeX,".as_slice(), b"METAFONT,", b"a BitMap file", b"makeindex"].iter().any(|p|
        s[8..s.len().min(32)].windows(p.len()).any(|w| w == *p)) { return true; }
    if [b"The Resource Compiler".as_slice(), b"<!DOCTYPE RCC", b"<!DOCTYPE qgis", b"<?xml version \"", b"package req",
        b"0123456789012345BZh", b"Creative Voice", b"# KDE Cookie"].iter().any(|p| s.starts_with(p)) ||
        matches!(s, [b'p', b'a', b'c', b'k', b'a', b'g', b'e', b'0'..=b'9', ..]) { return true; }
    if s.starts_with(b"\\") { return true; }
    fn found<const N: usize>(s: &[u8], prefixes: &[[u8; N]]) -> bool {
        s.first_chunk().is_some_and(|key| prefixes.binary_search(key).is_ok())
    }
    super::starts(s, &[
        b"!<arch>", b"!<thin>", b"$Suite", b"-----", b"/* CTF ", b"/* GIMP", b"/* XBM", b"/* XPM", b"00:00:", b"07070",
        b"=head", b"@ECHO", b"@echo", b"BEGIN:", b"BLENDER", b"CD001", b"Date:", b"FONT\0", b"From ",
        b"From:", b"HTTP/", b"NetCDF", b"POST ", b"PuTTY", b"REGEDIT", b"SQLite", b"This is Info", b"Type\0", b"WARC/",
        b"WEBVTT", b"data:", b"ecdsa-", b"root\0", b"scrypt\0", b"solid ", b"submsc", b"ustar", b"{\\rtf",
    ])
    || found(s, &[
        *b"$!", *b"%!", *b"%%", *b"%{", *b".\\", *b"7z", *b"@\xef", *b"BM", *b"C3", *b"I|", *b"LG", *b"M3", *b"MZ",
        *b"O:", *b"PK", *b"S0", *b"UB", *b"UU", *b"VZ", *b"X ", *b"X1", *b"XA", *b"``", *b"pN", *b"v\xff", *b"xz",
        *b"yx", *b"yz", *b"zz", *b"\xaaP", *b"\xbc@", *b"\xc9\xc4", *b"\xda\xfa", *b"\xf7Y", *b"\xf7\x83",
    ])
    || found(s, &[
        *b"\nGL", *b"\x1bE\x1b", *b"\x1bGH", *b"\x1bGM", *b"\x1bc\x1b", *b"#![", *b"'\\\"", *b"-h-", *b"777", *b":)\n",
        *b"ABX", *b"AF ", *b"AKT", *b"AMF", *b"ANP", *b"AON", *b"ASD", *b"BA\0", *b"BZ0", *b"BZh", *b"C64", *b"CI\0",
        *b"CO\0", *b"CO ", *b"CWS", *b"Cc:", *b"DF;", *b"DS\0", *b"DZ\0", *b"ELF", *b"FLV", *b"FP1", *b"FP2", *b"FWS",
        *b"GIF", *b"HCA", *b"HCB", *b"HPA", *b"HVL", *b"IC\0", *b"ID3", *b"IN;", *b"IP0", *b"K9!", *b"KB2", *b"LX\0",
        *b"LZ\0", *b"MO3", *b"MP+", *b"PNG", *b"PS ", *b"PS4", *b"PS9", *b"PmN", *b"QL5", *b"SBx", *b"Seg", *b"T4\x1a",
        *b"TD\0", *b"THX", *b"TOC", *b"To:", *b"U3D", *b"UFA", *b"UHA", *b"UHB", *b"VS\x1a", *b"ViG", *b"ZZ0", *b"flc",
        *b"flf", *b"msc", *b"td\0", *b"x T", *b"xkm", *b"xpa", *b"zPQ", *b"\xad6\"", *b"\xd9\xd9\xf7", *b"\xff\xff|",
        *b"\xff\xff~",
    ])
    || found(s, &[
        *b"\x000\0 ", *b"\0BON", *b"\0LOC", *b"\0MRM", *b"\0MVR", *b"\0Ope", *b"\0mlo", *b"\0mos", *b"\0ntf", *b"\0plo",
        *b"\0vol", *b"\x07\x07ch", *b"\n\n//", *b"\n#\n#", *b"\n<HE", *b"\n@re", *b"\r\n\x1aC", *b"\r\nSY", *b"\r#\r#",
        *b"\x1aFC\x1a", *b"\x1aQF\x1a", *b"\x1aarc", *b"\x1b%-1", *b"\x1bLua", *b"\"LIB", *b"\"lib", *b"#\n##",
        *b"#\r##", *b"# \r#", *b"# .P", *b"# HT", *b"# da", *b"# xm", *b"# xv", *b"#! r", *b"#!AM", *b"#!BP", *b"#!te",
        *b"## <", *b"## v", *b"##Sk", *b"##fi", *b"#%Mo", *b"#?RA", *b"#EXT", *b"#FIG", *b"#Inv", *b"#LyX", *b"#OPL",
        *b"#SUN", *b"#VRM", *b"#X3D", *b"#kmc", *b"#pmc", *b"#pmd", *b"#pmi", *b"#pml", *b"#usd", *b"$\nsh", *b"$@MI",
        *b"$ANS", *b"$FL2", *b"$FL3", *b"$HSF", *b"% -*", *b"% Bi", *b"%FDF", *b"%PDF", *b"%SEM", *b"%TGI", *b"%XDE",
        *b"%XDZ", *b"'.\\\"", *b"'Fro", *b"(***", *b"(*Th", *b"(*^\n", *b"(*^\r", *b"(C) ", *b"(SYS", *b"(aut", *b"(cus",
        *b"(def", *b"(exp", *b"(fp_", *b"(inp", *b"(kic", *b"(mod", *b"(sym", *b"(|SY", *b"** T", *b"*** ", *b"****",
        *b"**TI", *b"*BEG", *b"*PPD", *b"*STA", *b"*dvd", *b"*mbx", *b"+/v+", *b"+/v/", *b"+/v8", *b"+/v9", *b",AR7",
        *b"-- H", *b"-H2O", *b"-rom", *b".MCA", *b".MDA", *b".MDP", *b".RMF", *b".SYS", *b".key",
        *b".la ", *b".lo ", *b".snd", *b".sys", *b"// <", *b"//!M", *b"//Ma", *b"/1 :", *b"/dts", *b"0\0 \0",
        *b"0 HE", *b"0gaw", *b"1giM", *b"2278", *b"2BIT", *b"2GXT", *b"2IMG", *b"2OP\x1a", *b"3DSX", *b"4DH4",
        *b"4OP\x1a", *b"7kSt", *b"8BPS", *b":-) ", *b";; H", *b";ELC", *b";Gam", *b"<!SQ", *b"<!su", *b"<<bb", *b"<Boo",
        *b"<CPM", *b"<CUD", *b"<HEL", *b"<MIF", *b"<MML", *b"<Mak", *b"<PAC", *b"<SCR", *b"<TeX", *b"<aia", *b"<big",
        *b"<hta", *b"<map", *b"=pod", *b"=srl", *b"=\xc3\xb3r", *b"=\xf3rl", *b"@  M", *b"@ MF", *b"@(#)", *b"@CT ",
        *b"@Cor", *b"@ECL", *b"@PJL", *b"@abs", *b"@art", *b"@boo", *b"@c @", *b"@dat", *b"@doc", *b"@inb", *b"@inc",
        *b"@inp", *b"@man", *b"@mis", *b"@opa", *b"@phd", *b"@pre", *b"@tec", *b"@unp", *b"A#S#", *b"ABF ", *b"ABF2",
        *b"AC1.", *b"AC10", *b"AC2.", *b"ACMP", *b"ADIF", *b"ADRV", *b"ADU1", *b"ADU2", *b"AES\0", *b"AGD2", *b"AGD3",
        *b"AGD4", *b"AKPK", *b"AMAN", *b"AMOS", *b"AMSh", *b"AMVS", *b"ANDR", *b"APIC", *b"APS1", *b"ARF_", *b"ARMo",
        *b"ARP.", *b"ARRI", *b"ARRO", *b"ASTM", *b"ATES", *b"ATF\t", *b"AUDI", *b"AVG7", *b"AWBM", *b"AmBk", *b"AmBs",
        *b"AmIc", *b"AmSp", *b"AxGr", *b"B&W2", *b"B000", *b"BB3D", *b"BC\xc0\xde", *b"BZ3v", *b"Bagp", *b"Bamb",
        *b"BeEp", *b"Begi", *b"Bitm", *b"Blin", *b"Bloc", *b"Boch", *b"Borl", *b"Brai", *b"B\xab8\x07", *b"C128",
        *b"C565", *b"CC2x", *b"CRfs", *b"Caml", *b"ChfL", *b"Clam", *b"Clie", *b"Coba", *b"Cr24", *b"CrM!", *b"CrM2",
        *b"Crm!", *b"Crm2", *b"Crsh", *b"Ctrs", *b"CyrS", *b"D1.0", *b"DanM", *b"Deco", *b"Dirk", *b"Draw", *b"E2UN",
        *b"Embl", *b"Exec", *b"Extr", *b"FC14", *b"FORM", *b"FS21", *b"FS30", *b"Fasd", *b"Fias", *b"Forw", *b"GET ",
        *b"GVar", *b"Game", *b"Glul", *b"GtaS", *b"HDCS", *b"HDMV", *b"HDOC", *b"HG10", *b"HLSQ", *b"HM3W", *b"HPHP",
        *b"HREF", *b"HVQM", *b"HWP ", *b"IAvS", *b"ID;P", *b"IM*H", *b"ISc(", *b"IT01", *b"IT02", *b"Inno", *b"IsZ!",
        *b"JRch", *b"Jasc", *b"Jets", *b"Joy!", *b"Jung", *b"K9Pe", *b"Karm", *b"KenS", *b"KiSS", *b"KpGr", *b"LM89",
        *b"Lamm", *b"Libv", *b"LinS", *b"MC0.", *b"MCom", *b"MDmd", *b"MP3\x1a", *b"MT20", *b"MThd", *b"MV -", *b"Maes",
        *b"Myth", *b"N#! ", *b"NeXT", *b"NetS", *b"NetW", *b"Netl", *b"Nove", *b"NuFi", *b"Nupp", *b"N\xc3\xb5F",
        *b"N\xf5F\xe9", *b"OTTO", *b"OZ\xc3\x9d", *b"Obse", *b"Octa", *b"OggS", *b"Ora ", *b"PO^Q", *b"PP11", *b"PP20",
        *b"PReg", *b"PS-X", *b"Pain", *b"Path", *b"PcPh", *b"Pipe", *b"R-AX", *b"RE~^", *b"RF64", *b"RIFF", *b"RS-I",
        *b"Rar!", *b"Rast", *b"Rela", *b"Rune", *b"SAdT", *b"SB21", *b"SC68", *b"SCgf", *b"SChF", *b"SQ B", *b"SX96",
        *b"Salt", *b"Sfff", *b"Sign", *b"SnAp", *b"Spli", *b"Star", *b"Stuf", *b"SymM", *b"SymV", *b"T3-i", *b"T707",
        *b"TABL", *b"TADS", *b"TDB ", *b"TFMX", *b"TKEY", *b"TNES", *b"TPF0", *b"TPH2", *b"TRSN", *b"TTA1", *b"TWIN",
        *b"TZif", *b"TiEm", *b"ToKy", *b"U2Fs", *b"UC2\x1a", *b"UF2\n", *b"ULEB", *b"UN05", *b"UNIF", *b"UPS1", *b"UTE+",
        *b"Unis", *b"Uzna", *b"Vgm ", *b"VimC", *b"VoIP", *b"Warc", *b"Wina", *b"Xcur", *b"XhDr", *b"Xref", *b"ZZ \0",
        *b"Zend", *b"[Adb", *b"[Bit", *b"[Equ", *b"[Map", *b"[pla", *b"_A2m", *b"_SGI", *b"_SM3", *b"__BU", *b"age-",
        *b"askw", *b"aspe", *b"audf", *b"avao", *b"axgx", *b"b0VI", *b"b0na", *b"bFLT", *b"barr", *b"begi", *b"begm",
        *b"blob", *b"bnry", *b"bpli", *b"btrf", *b"bvx-", *b"bvx1", *b"bvx2", *b"bvxn", *b"caff", *b"cone", *b"core",
        *b"crM!", *b"crM2", *b"crm!", *b"crm2", *b"csco", *b"cyd!", *b"d13:", *b"d4:i", *b"d7:c", *b"d8:a", *b"deli",
        *b"dex\n", *b"dey\n", *b"dive", *b"dlV1", *b"dlV2", *b"drpm", *b"fLaC", *b"farb", *b"g GC", *b"gfMR", *b"glTF",
        *b"glfH", *b"glsB", *b"gmon", *b"gpch", *b"hopp", *b"hsi1", *b"hsqs", *b"iLO3", *b"iRiv", *b"icns", *b"iptr",
        *b"kbd!", *b"kych", *b"lect", *b"llvc", *b"llvm", *b"mdbm", *b"mozL", *b"mpu4", *b"msgc", *b"naUz", *b"nut/",
        *b"ofTA", *b"osu ", *b"pM85", *b"pM86", *b"pbj\0", *b"pedi", *b"pk\x08\x08", *b"pl_c", *b"ply\n", *b"pmf\0",
        *b"pmvi", *b"pst0", *b"qktk", *b"qktn", *b"qoaf", *b"qoif", *b"qpre", *b"qres", *b"qv4c", *b"q\xe8#]", *b"rdqx",
        *b"regf", *b"rtfd", *b"r\xb5J\x86", *b"sTaC", *b"sim6", *b"sk-e", *b"sk-s", *b"snoo", *b"spec", *b"sprs",
        *b"sqsh", *b"ssh-", *b"s\xb2\x90\xf4", *b"tfMR", *b"ttcf", *b"v9.6", *b"vdex", *b"vhdx", *b"wOF2", *b"wOFF",
        *b"wdex", *b"wsdl", *b"wvpk", *b"xFSd", *b"xMov", *b"xSce", *b"xar!", *b"xbto", *b"xclb", *b"yypr",
        *b"z\xc3\xc6\xc6", *b"{VER", *b"{\\pw", *b"{\\ur", *b"{g\x85\xbe", *b"{tit", *b"\x88NOA", *b"\x88OPS",
        *b"\x88\x88\x88\x88", *b"\x89HDF", *b"\x89OPS", *b"\x8aMNG", *b"\x8bBAC", *b"\x8bJNG", *b"\x8f\xaf\xac\x84",
        *b"\x8f\xaf\xac\x8c", *b"\x913HF", *b"\x93NUM", *b"\xabKTX", *b"\xad\xfd\xea\xad", *b"\xaf\xfe\xda\xda",
        *b"\xbe\xefAB", *b"\xbf\xf8\xbdI", *b"\xc0HBV", *b"\xc0HRB", *b"\xc2\xa8MP", *b"\xc9\xc5\xe6\xd7", *b"\xcd jm",
        *b"\xce\xda\xde\xfa", *b"\xd7f\x0c\xa5", *b"\xda\xda\xfe\xaf", *b"\xdc\xdc\r\n", *b"\xddsfs", *b"\xe6Y\x1b\xbf",
        *b"\xed\xab\xed\xfe", *b"\xed\xad\xef\xac", *b"\xed\xfe\xda\xbe", *b"\xef\xac\x88\xe5", *b"\xf6\xf6\xf6\xf6",
        *b"\xfa\xfa\xfa\xfa", *b"\xfePBC", *b"\xfebin", *b"\xffBIO", *b"\xffBSG", *b"\xffWPC", *b"\xfftOc",
        *b"\xff\xa0\xff\xa8", *b"\xff\xfe\xff\x0e",
    ])
    || found(s, &[
        *b" ncells:", *b"# ACE/gr", *b"# Bazaar", *b"# CAR ar", *b"# GIMP C", *b"# Grace ", *b"# LAMMPS", *b"# Magic ",
        *b"# Netsca", *b"# PaCkAg", *b"# abook ", *b"# ipl ge", *b"# v2 git", *b"/* Forma", *b"0       ", *b"0xabcdef",
        *b"<stata_d", *b"ALPHA-TR", *b"AntiVir ", *b"AutoCAD ", *b"C\0\0\0R\0\0\0", *b"Common s", *b"Content-",
        *b"Extended", *b"FiLeStAr", *b"FileId=T", *b"FirstNam", *b"GNU tar-", *b"Header\r\n", *b"HeaderLe", *b"ISO-1030",
        *b"Identifi", *b"Imagefil", *b"Interpla", *b"Interpre", *b"Kaydara ", *b"L\0R\0F\0\0\0", *b"LinuxGue",
        *b"MIME-Ver", *b"MainOrBo", *b"Manifest", *b"MeTaSt00", *b"Message-", *b"MetaView", *b"Microsof", *b"Nullsoft",
        *b"Only in ", *b"PaRtImAg", *b"Playdate", *b"RCS file", *b"Received", *b"Return-P", *b"Subject:", *b"Synth4.0",
        *b"Windows ", *b"WithouFr", *b"WithoutF", *b"WordPro\r", *b"agent-id", *b"book\0\0\0\0", *b"btsnoop\0",
        *b"constant", *b"echo off", *b"eval \"ex", *b"eval '(e", *b"eval 'ex", *b"extproc ", *b"filedesc", *b"generate",
        *b"gimp xcf", *b"id=image", *b"manifest", *b"minidump", *b"perl-sto", *b"personal", *b"return-p", *b"screen m",
        *b"trace32 ",
    ])
}
