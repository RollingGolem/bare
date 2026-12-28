use super::*;

pub enum Mux { Null, Raw, FrameCrc, Y4m, Ppm, Pgm, Bmp }

impl Mux {
    pub fn new(j: &Job, source: &Source, plan: &mut Plan, sink: &mut Sink) -> Option<Self> {
        let f = &j.out;
        let copy = j.codec == "copy";
        if copy && (!j.filter.is_empty() || !f.pix.is_empty() || !f.size.is_empty() || j.pass ||
            f.seek != 0 || f.duration.is_some() || j.inputs[0].seek != 0 || j.inputs[0].duration.is_some()) { return None; }
        let packet = copy && matches!(j.inputs[0].extension(),"png" | "PNG") &&
            matches!(j.inputs[0].format,"" | "png_pipe" | "image2");
        let mode = match f.format {
            "image2pipe" if packet => Self::Raw,
            "" | "image2" if packet && f.extension() == "png" && plan.frames.len() == 1 => Self::Raw,
            "null" if matches!(j.codec, "" | "rawvideo" | "wrapped_avframe" | "copy") => Self::Null,
            "rawvideo" | "crc" => Self::Raw,
            "framecrc" if !copy => Self::FrameCrc,
            "yuv4mpegpipe" => Self::Y4m,
            "" if matches!(f.extension(), "rgb" | "yuv") => Self::Raw,
            "" if f.extension() == "y4m" => Self::Y4m,
            "" | "image2" | "image2pipe" => {
                if f.format.is_empty() && !matches!(f.extension(),"ppm" | "pgm" | "bmp") { return None; }
                if f.format != "image2pipe" && (plan.frames.len() != 1 || !matches!(sink.target,Target::New { .. })) { return None; }
                let codec = if j.codec.is_empty() && f.format != "image2pipe" { f.extension() } else { j.codec };
                match codec { "ppm" => Self::Ppm, "pgm" => Self::Pgm, "bmp" => Self::Bmp, _ => return None }
            }
            _ => return None,
        };
        let p = &mut plan.pixels;
        let d = p.dst;
        if source.aspect.mpeg && p.scaled { return None; }
        match mode {
            Self::Null => {}
            Self::Raw | Self::FrameCrc => {
                if copy {
                    if !packet && !matches!(j.inputs[0].format,"rawvideo" | "yuv4mpegpipe") && j.inputs[0].extension() != "y4m" { return None; }
                } else if !matches!(j.codec,"" | "rawvideo") { return None; }
                if source.unusual && f.pix.is_empty() && !j.filter.contains("format=") { return None; }
                if matches!(mode,Self::FrameCrc) {
                    if f.seek != 0 || j.inputs.iter().any(|f| f.seek != 0) { return None; }
                    let sar = match source.aspect.ratio { (0,0) => "0/1", (1,1) if !p.scaled => "1/1", _ => return None };
                    if !f.bitexact { sink.write(b"#software: ")?; sink.write(ENCODER)?; sink.write(b"\n")?; }
                    sink.write(format!("#tb 0: {}/{}\n#media_type 0: video\n#codec_id 0: rawvideo\n#dimensions 0: {}x{}\n#sar 0: {sar}\n",
                        plan.rate.1,plan.rate.0,d.w,d.h).as_bytes())?;
                }
            }
            Self::Y4m => {
                if !matches!(j.codec,"" | "wrapped_avframe") || plan.frames.is_empty() || source.unusual ||
                    p.scaled && source.aspect.ratio != (0,0) { return None; }
                let mut aspect = source.aspect;
                let (x,y) = aspect.ratio;
                if x != y && (d.w*x < y || d.h*y < x || j.filter.contains("transpose") || !j.complex.is_empty()) { return None; }
                if d.pix == Pix::Gray {
                    if !p.luma_only() && (p.scaled || p.src.pix != Pix::Gray || aspect.range.is_empty()) { aspect.range = "FULL"; }
                } else if d.pix != p.src.pix { aspect.range = ""; }
                sink.write(&y4m(d,plan.rate,aspect)?)?;
            }
            Self::Ppm => if d.pix != Pix::Rgb48 { p.format(Pix::Rgb)?; },
            Self::Pgm => if d.pix != Pix::Gray16 { p.format(Pix::Gray)?; },
            Self::Bmp if source.unusual => return None,
            Self::Bmp => p.format(match d.pix {
                Pix::Gray => Pix::Gray, Pix::Rgba | Pix::Bgra | Pix::Ya => Pix::Bgra, _ => Pix::Bgr,
            })?,
        }
        if source.aspect.range == "FULL" && source.layout.pix.planes() > 1 && p.dst.pix != p.src.pix && !p.luma_only() { return None; }
        if source.unusual && !matches!(mode,Self::Null) && !matches!(p.dst.pix,Pix::Rgb | Pix::Bgr | Pix::Rgba | Pix::Bgra) { return None; }
        Some(mode)
    }

    pub fn write(&self, d: Layout, pts: usize, bytes: &[u8], sink: &mut Sink) -> Option<()> {
        match self {
            Self::Null | Self::Raw => {}
            Self::FrameCrc => return sink.write(format!("0, {pts:10}, {pts:10},        1, {:8}, 0x{:08x}\n",
                bytes.len(),zip::adler32(0,bytes)).as_bytes()),
            Self::Y4m => sink.write(b"FRAME\n")?,
            Self::Ppm | Self::Pgm => {
                let kind = if matches!(self,Self::Ppm) { 6 } else { 5 };
                let max = if matches!(d.pix,Pix::Rgb48 | Pix::Gray16) { 65535 } else { 255 };
                sink.write(format!("P{kind}\n{} {}\n{max}\n",d.w,d.h).as_bytes())?;
            }
            Self::Bmp => return bmp(d,bytes,sink),
        }
        sink.write(bytes)
    }
}

fn y4m(d: Layout, rate: Rate, a: Aspect) -> Option<Vec<u8>> {
    let kind = match d.pix {
        Pix::Y420 if a.mpeg => "420mpeg2 XYSCSS=420MPEG2",
        Pix::Y420 => "420jpeg XYSCSS=420JPEG",
        Pix::Y422 => "422 XYSCSS=422",
        Pix::Y444 => "444 XYSCSS=444",
        Pix::Gray => "mono",
        _ => return None,
    };
    let mut s = format!("YUV4MPEG2 W{} H{} F{}:{} Ip A{}:{} C{kind}",d.w,d.h,rate.0,rate.1,a.ratio.0,a.ratio.1);
    if !a.range.is_empty() { s.push_str(" XCOLORRANGE="); s.push_str(a.range); }
    s.push('\n');
    Some(s.into_bytes())
}

fn bmp(d: Layout, bytes: &[u8], sink: &mut Sink) -> Option<()> {
    let row = d.plane(0).stride();
    let pad = (4-row%4)%4;
    let size = d.h*(row+pad);
    let start = if d.pix == Pix::Gray { 1078 } else { 54 };
    let mut out = buffer(start+size)?;
    out[..2].copy_from_slice(b"BM");
    for (i,n) in [(2,start+size),(10,start),(14,40),(18,d.w),(22,d.h),(26,1),(28,d.pix.step()*8),(34,size)] {
        out[i..i+4].copy_from_slice(&(n as u32).to_le_bytes());
    }
    for (i,q) in out[54..start].as_chunks_mut::<4>().0.iter_mut().enumerate() { q[..3].fill(i as u8); }
    for (dst,src) in out[start..].chunks_exact_mut(row+pad).zip(bytes.chunks_exact(row).rev()) {
        dst[..row].copy_from_slice(src);
    }
    sink.write(&out)
}
