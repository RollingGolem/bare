use super::*;

pub type Word = &'static str;

pub fn number(s: &str) -> Option<usize> {
    if s.is_empty() || s.len() > 9 || !s.bytes().all(|c| c.is_ascii_digit()) { return None; }
    Some(s.bytes().fold(0, |n,c| n * 10 + (c - b'0') as usize))
}

pub fn decimal(s: &str) -> Option<(usize,usize)> {
    if let Some((a,b)) = s.split_once('.') {
        if b.len() > 6 { return None; }
        let scale = 10usize.pow(b.len() as u32);
        Some((number(a)? * scale + number(b)?, scale))
    } else { Some((number(s)?,1)) }
}

// Durations are parsed once in microseconds. Keep frame and sample clocks rational.
pub fn time(s: &str) -> Option<usize> {
    let us = if s.contains(':') {
        let mut words = s.rsplit(':');
        let seconds = words.next()?;
        if seconds.split('.').next()?.len() > 2 { return None; }
        let (secs,d) = decimal(seconds)?;
        let m = words.next()?;
        let h = words.next().unwrap_or("0");
        if words.next().is_some() || m.len() > 2 || h.len() > 2 || number(m)? >= 60 || secs >= 60*d { return None; }
        (number(h)? * 3600 + number(m)? * 60) * 1_000_000 + secs * (1_000_000/d)
    } else {
        let (digits,unit) = if let Some(x) = s.strip_suffix("us") { (x,1) }
            else if let Some(x) = s.strip_suffix("ms") { (x,1_000) }
            else { (s.strip_suffix('s').unwrap_or(s),1_000_000) };
        let (n,d) = decimal(digits)?;
        if n > 86400 * d * (1_000_000 / unit) || d > unit { return None; }
        n * (unit/d)
    };
    (us <= 86_400_000_000).then_some(us)
}

#[derive(Default)]
pub struct File {
    pub name: Word,
    pub format: Word,
    pub seek: usize,
    pub duration: Option<usize>,
    pub sample_rate: Option<usize>,
    pub channels: Option<usize>,
    pub size: Word,
    pub pix: Word,
    pub fps: Word,
    forced: bool,
    pub start: Option<usize>,
    pub bitexact: bool,
}

impl File {
    pub fn extension(&self) -> Word { self.name.rsplit_once('.').map_or("", |(_,ext)| ext) }
    fn end(&mut self, to: Option<usize>) -> Option<()> {
        if let Some(t) = to {
            if self.duration.is_some() { return None; }
            self.duration = Some(t.checked_sub(self.seek)?);
        }
        if self.forced && (self.seek != 0 || self.duration.is_some()) { return None; }
        (self.duration != Some(0)).then_some(())
    }
}

#[derive(Default)]
pub struct Job {
    pub inputs: Vec<File>,
    pub out: File,
    pub silent: bool,
    pub codec: Word,
    pub frames: Option<usize>,
    pub filter: Word,
    pub complex: Word,
    pub map: Word,
    pub pass: bool,
    pub strip: bool,
}

fn set(slot: &mut Word, value: Word) -> Option<()> {
    if !slot.is_empty() || value.is_empty() { return None; }
    *slot = value;
    Some(())
}

fn put(slot: &mut Option<usize>, value: usize) -> Option<()> {
    slot.replace(value).is_none().then_some(())
}

fn idle_stdin() -> Option<()> {
    let st = sys::do_fstat(0)?;
    match fs::kind(&st) {
        0o020000 if st.rdev == 0x103 => Some(()),
        sys::S_IFREG if unsafe { sys::lseek(0,0,1) } == st.size => Some(()),
        sys::S_IFIFO => {
            let mut p = sys::Pollfd { fd: 0, events: 1, revents: 0 };
            (unsafe { sys::poll(&mut p,1,0) } == 1 && p.revents == 16).then_some(())
        }
        _ => None,
    }
}

impl Job {
    pub fn audio(&self) -> bool {
        let f = &self.inputs[0];
        match f.format {
            "lavfi" => f.name == "anullsrc" || f.name.starts_with("anullsrc="),
            "" => matches!(f.extension(), "wav" | "WAV" | "flac" | "FLAC"),
            "wav" | "flac" => true,
            fmt => audio::pcm(fmt),
        }
    }

    pub fn parse(args: &[&'static [u8]]) -> Option<Self> {
        if !(5..=128).contains(&args.len()) { return None; }
        let word = |b: &'static [u8]| core::str::from_utf8(b).ok().filter(|s| !s.is_empty() && s.len() <= 1024);
        let (&dest, words) = args[1..].split_last()?;
        let last = words.iter().rposition(|&w| w == b"-i")?;
        let mut j = Self::default();
        let mut f = File::default();
        let (mut log,mut overwrite,mut nostdin) = ("","",false);
        let (mut video,mut audio,mut to) = (false,false,None);
        let mut i = 0;
        while i < words.len() {
            let key = word(words[i])?;
            let out = i > last;
            i += 1;
            let mut arg = || { i += 1; word(words.get(i-1)?) };
            match key {
                "-v" | "-loglevel" => set(&mut log,arg()?)?,
                "-hide_banner" | "-nostats" | "-xerror" | "-sn" | "-dn" => {}
                "-y" | "-n" => set(&mut overwrite,key)?,
                "-nostdin" => nostdin = true,
                "-threads" | "-filter_threads" | "-filter_complex_threads" if number(arg()?)? <= 64 => {}
                "-i" => {
                    f.name = arg()?;
                    f.end(to.take())?;
                    if j.inputs.len() == 8 { return None; }
                    j.inputs.push(core::mem::take(&mut f));
                }
                "-f" => set(&mut f.format,arg()?)?,
                "-ss" if f.seek == 0 => f.seek = time(arg()?)?,
                "-t" => put(&mut f.duration, time(arg()?)?)?,
                "-to" => put(&mut to, time(arg()?)?)?,
                "-bitexact" => f.bitexact = true,
                "-an" => video = true,
                "-vn" => audio = true,
                "-ar" => { audio = true; put(&mut f.sample_rate, number(arg()?)?)?; }
                "-ac" => { audio = true; put(&mut f.channels, number(arg()?)?)?; }
                "-s" | "-video_size" if !out || key == "-s" => { video = true; set(&mut f.size,arg()?)?; }
                "-pix_fmt" | "-pixel_format" if !out || key == "-pix_fmt" => { video = true; set(&mut f.pix,arg()?)?; }
                "-framerate" if !out => { video = true; set(&mut f.fps,arg()?)?; }
                "-r" | "-r:v" => { video = true; f.forced = !out; set(&mut f.fps,arg()?)?; }
                "-start_number" if !out => { video = true; put(&mut f.start,number(arg()?)?)?; }
                "-filter_complex" => { video = true; set(&mut j.complex,arg()?)?; }
                _ if !out => return None,
                "-map" => set(&mut j.map,arg()?)?,
                "-map_metadata" if arg()? == "-1" => j.strip = true,
                "-c" | "-codec" => set(&mut j.codec,arg()?)?,
                "-c:v" | "-vcodec" | "-codec:v" => { video = true; set(&mut j.codec,arg()?)?; }
                "-c:a" | "-acodec" | "-codec:a" => { audio = true; set(&mut j.codec,arg()?)?; }
                "-vf" | "-filter:v" => { video = true; set(&mut j.filter,arg()?)?; }
                "-af" | "-filter:a" => { audio = true; set(&mut j.filter,arg()?)?; }
                "-frames" | "-frames:v" | "-vframes" => { video = true; put(&mut j.frames,number(arg()?)?)?; }
                "-fps_mode" | "-fps_mode:v" if matches!(arg()?, "passthrough" | "vfr") => { video = true; j.pass = true; }
                _ => return None,
            }
        }
        j.silent = match log {
            "error" | "16" => false,
            "quiet" | "-8" | "fatal" | "8" | "panic" | "0" => true,
            _ => return None,
        };
        if j.inputs.is_empty() || video && j.audio() || audio && !j.audio() { return None; }
        if j.codec == "copy" && j.inputs.iter().any(|f| f.forced) { return None; }
        if j.complex.is_empty() {
            if j.inputs.len() != 1 || !matches!(j.map, "" | "0" | "0:0") && !(if j.audio() {
                matches!(j.map, "0:a" | "0:a:0")
            } else { matches!(j.map, "0:v" | "0:v:0") }) { return None; }
        } else if !j.filter.is_empty() || j.codec == "copy" { return None; }
        if !nostdin { idle_stdin()?; }
        f.name = word(dest)?;
        f.end(to)?;
        j.out = f;
        Some(j)
    }
}
