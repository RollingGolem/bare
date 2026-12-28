use super::*;

struct Checked<'a> { reader: &'a mut Reader, mode: Mode, crc: u32 }
impl Input for Checked<'_> {
    fn chunk(&mut self, used: usize, want: usize) -> Option<&[u8]> {
        self.crc = self.mode.crc32b(self.crc, self.reader.take(used)?);
        self.reader.chunk(0, want)
    }
}

pub(super) fn encode(encoder: &mut zip::Encoder, r: &mut Reader, src: &Source, o: &Options, dest: i32) -> Result<(Stats, i32), Failure> {
    let save = o.name.unwrap_or(true);
    let name = save && src.file.is_some();
    let stamp = if save { u32::try_from(src.timestamp()).unwrap_or(0) } else { 0 };
    let level = match o.level { 1 => 4, 9 => 2, _ => 0 };
    let mut header = vec![0x1f, 0x8b, 8, if name { 8 } else { 0 }];
    header.extend(stamp.to_le_bytes());
    header.extend([level, 3]);
    if name { header.extend(cli::base(src.name)); header.push(0); }
    let overhead = header.len() + 8;
    let mut packed = 0;
    let mut send = |data: &[u8]| {
        if let Err(e) = sys::write_all(dest, data) { error(&src.dest, &sys::strerr(e)); cli::exit(1); }
        packed += data.len();
        Some(())
    };
    report::start(o, src);
    let warning = save && stamp == 0 && src.stat.mode & sys::S_IFMT == sys::S_IFREG;
    if warning && !o.quiet {
        say(&[b"gzip: ", src.name, b": warning: file timestamp out of range for gzip format\n"]);
    }
    send(&header);
    let mut input = Checked { reader: r, mode: Mode::new(false, true), crc: 0 };
    if encoder.deflate(&mut input, o.level, &mut send).is_none() {
        error(src.name, &sys::strerr(input.reader.error));
        return Err(Failure::Stop);
    }
    let size = input.reader.pos;
    let trailer = input.crc as u64 | (size as u64) << 32;
    send(&trailer.to_le_bytes());
    Ok((Stats { size, packed, overhead, ..Stats::default() }, if warning { 2 } else { 0 }))
}
