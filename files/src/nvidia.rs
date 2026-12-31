// One-shot, read-only nvidia-smi reports on the board and driver checked below.
use bare::{cli, fs, num::digits, prelude::*, rt, sys, time};
pub mod rm;

type Arg = &'static [u8];
const DRIVER: Arg = b"620.85.02";
const MODEL: Arg = b"NVIDIA GeForce RTX 5080";
const GPUS: Arg = b"/proc/driver/nvidia/gpus";

#[derive(Clone, Copy)]
enum Field {
    Text(Arg), Uuid, Bus, Vbios, Timestamp, Memory(usize), Busy(usize),
    Clock(usize), Power(usize), Temperature, State,
}
impl Field {
    fn unit(self) -> Arg {
        match self {
            Self::Memory(_) => b"MiB", Self::Busy(_) => b"%", Self::Clock(_) => b"MHz",
            Self::Power(_) => b"W", _ => b"",
        }
    }
}

fn column(key: Arg) -> Option<(Arg, Field)> {
    use Field::*;
    let name: Arg = match key {
        b"gpu_name" => b"name", b"gpu_uuid" => b"uuid", b"gpu_bus_id" => b"pci.bus_id",
        b"clocks.gr" => b"clocks.current.graphics", b"clocks.mem" => b"clocks.current.memory",
        b"clocks.video" => b"clocks.current.video",
        b"gpu.power.draw.average" => b"power.draw.average", b"gpu.power.draw.instant" => b"power.draw.instant",
        b"gpu.power.requested_limit" => b"power.limit", b"gpu.power.current_limit" => b"enforced.power.limit",
        _ => key,
    };
    let value = match name {
        b"index" => Text(b"0"), b"count" => Text(b"1"), b"name" => Text(MODEL),
        b"driver_version" | b"kmd_version" => Text(DRIVER), b"compute_cap" => Text(b"12.0"),
        b"uuid" => Uuid, b"pci.bus_id" => Bus, b"vbios_version" => Vbios,
        b"timestamp" if rt::getenv(b"TZDIR").is_none() && rt::getenv(b"TZ").is_none_or(|s|
            !s.starts_with(b"/") && !s.starts_with(b":") && !s.contains(&b'.')) => Timestamp,
        b"memory.used" => Memory(0), b"memory.free" => Memory(1), b"memory.total" => Memory(2), b"memory.reserved" => Memory(3),
        b"utilization.gpu" => Busy(0), b"utilization.memory" => Busy(1), b"utilization.encoder" => Busy(2),
        b"utilization.decoder" => Busy(3), b"utilization.jpeg" => Busy(4), b"utilization.ofa" => Busy(5),
        b"clocks.current.graphics" => Clock(0), b"clocks.current.memory" => Clock(1), b"clocks.current.video" => Clock(2),
        b"power.draw" | b"power.draw.average" => Power(0), b"power.draw.instant" => Power(1),
        b"power.limit" => Power(2), b"enforced.power.limit" => Power(3),
        b"temperature.gpu" => Temperature, b"pstate" => State,
        _ => return None,
    };
    Some((name, value))
}

#[derive(Default)]
struct Query { fields: Vec<(Arg, Field)>, id: Option<Arg>, header: bool, units: bool }
fn parse(args: &[Arg]) -> Option<Query> {
    let mut q = Query::default();
    if matches!(args, [b"-L" | b"--list-gpus"]) { return Some(q); }
    let (mut fields, mut format) = (None, None);
    let mut words = args.iter().copied();
    while let Some(word) = words.next() {
        let (key, value) = match sys::find_byte(word, b'=') {
            Some(i) => (&word[..i], &word[i + 1..]), None => (word, words.next()?),
        };
        let slot = match key {
            b"--query-gpu" => &mut fields, b"--format" => &mut format, b"--id" | b"-i" => &mut q.id, _ => return None,
        };
        if slot.replace(value).is_some() { return None; }
    }
    (q.header, q.units) = match format? {
        b"csv" => (true, true), b"csv,noheader" => (false, true), b"csv,nounits" => (true, false),
        b"csv,noheader,nounits" | b"csv,nounits,noheader" => (false, false), _ => return None,
    };
    for name in fields?.split(|&c| c == b',') {
        if q.fields.len() == 64 { return None; }
        q.fields.push(column(name)?);
    }
    Some(q)
}

fn number(out: &mut Vec<u8>, n: u32) { out.extend(digits(n as u64, &mut [0; 20])); }

// nvidia-smi converts to single precision before printing two decimal places.
fn decimal(out: &mut Vec<u8>, value: f32) {
    let scaled = value as f64 * 100.;
    let n = scaled as u32;
    let rest = scaled - n as f64;
    let rounded = n + (rest > 0.5 || rest == 0.5 && n & 1 != 0) as u32;
    number(out, rounded / 100);
    out.extend([b'.', b'0' + (rounded / 10 % 10) as u8, b'0' + (rounded % 10) as u8]);
}

// This Fedora manifest ships with nvidia-smi. It changes on upgrade even before the new module boots.
fn same_release() -> Option<()> {
    let file = fs::regular(fs::CWD, b"/usr/share/nvidia/files.d/sandboxutils-filelist.json", false).ok()?;
    let mut block = [0; 1024];
    fs::pread(file.0, 0, &mut block).ok()?;
    sys::find(&block, &[b"\"libcuda.so.", DRIVER, b"\""].concat())?;
    let version = sys::read_file(b"/proc/driver/nvidia/version").ok()?;
    version.strip_prefix(b"NVRM version: NVIDIA UNIX Open Kernel Module for x86_64  ")?
        .strip_prefix(DRIVER)?.strip_prefix(b"  Release Build ")?;
    Some(())
}

fn report(q: Query) -> Option<Vec<u8>> {
    if fs::privileged() || [b"LD_PRELOAD".as_slice(), b"LD_LIBRARY_PATH", b"NVML_LOG_FILE", b"NVML_LOG_LEVEL"]
        .iter().any(|k| rt::getenv(k).is_some()) { return None; }
    same_release()?;
    let entries = fs::entries(GPUS, false).ok()?;
    let mut cards = sys::entries(&entries).map(|(_, _, n)| &n[..n.len() - 1]).filter(|n| !matches!(*n, b"." | b".."));
    let slot = cards.next()?;
    if cards.next().is_some() || slot.len() != 12 || !slot.iter().enumerate().all(|(i, &c)| match i {
        4 | 7 => c == b':', 10 => c == b'.', _ => c.is_ascii_hexdigit(),
    }) { return None; }
    let pci = |file: Arg| sys::read_file(&[b"/sys/bus/pci/devices/", slot, file].concat()).ok();
    if pci(b"/modalias")?.trim_ascii() != b"pci:v000010DEd00002C02sv000019DAsd00001762bc03sc00i00"
        || pci(b"/power/runtime_status")?.trim_ascii() != b"active" { return None; }
    let info = sys::read_file(&[GPUS, b"/", slot, b"/information"].concat()).ok()?;
    let property = |key: Arg| info.split(|&c| c == b'\n').find_map(|s| s.strip_prefix(key)).map(<[u8]>::trim_ascii);
    if property(b"Model:")? != MODEL || property(b"GPU Firmware:")? != DRIVER || property(b"Device Minor:")? != b"0"
        || property(b"GPU Excluded:")? != b"No" || property(b"Bus Location:")? != slot { return None; }
    let uuid = property(b"GPU UUID:")?;
    if uuid.len() != 40 || !uuid.strip_prefix(b"GPU-")?.iter().enumerate().all(|(i, &c)| match i {
        8 | 13 | 18 | 23 => c == b'-', _ => c.is_ascii_hexdigit(),
    }) { return None; }
    let mut bus = [b"0000", slot].concat();
    bus.make_ascii_uppercase();
    if q.id.is_some_and(|i| i != b"0" && i != uuid && i != slot && i != bus) { return None; }

    let data = rm::read(&q.fields)?;
    if q.fields.is_empty() { return Some([b"GPU 0: ", MODEL, b" (UUID: ", uuid, b")\n"].concat()); }
    let mut out = Vec::with_capacity(q.fields.len() * 40);
    if q.header {
        for (i, &(name, field)) in q.fields.iter().enumerate() {
            if i > 0 { out.extend(b", "); }
            out.extend(name);
            if !field.unit().is_empty() { out.extend(b" ["); out.extend(field.unit()); out.push(b']'); }
        }
        out.push(b'\n');
    }
    let mut timestamp = None;
    for (i, &(_, field)) in q.fields.iter().enumerate() {
        if i > 0 { out.extend(b", "); }
        match field {
            Field::Text(s) => out.extend(s),
            Field::Uuid => out.extend(uuid),
            Field::Bus => out.extend(&bus),
            Field::Vbios => {
                let v = property(b"Video BIOS:")?;
                if v.len() != 14 || !v.split(|&c| c == b'.').all(|part| part.len() == 2 && part.iter().all(u8::is_ascii_hexdigit)) { return None; }
                out.extend(v.to_ascii_uppercase());
            }
            Field::Timestamp => {
                let now = timestamp.get_or_insert_with(|| sys::now(0));
                if now.sec <= 0 { return None; }
                time::strftime(b"%Y/%m/%d %H:%M:%S.", &time::local(now.sec), false, &mut out);
                out.extend(&digits((1000 + now.nsec / 1_000_000) as u64, &mut [0; 20])[1..]);
            }
            Field::Memory(k) => number(&mut out, data.memory[k]),
            Field::Busy(k) if data.utilization[k] <= 100 => number(&mut out, data.utilization[k]),
            Field::Clock(k) if data.clocks[k] > 0 => number(&mut out, data.clocks[k]),
            Field::Power(k) if (1..u32::MAX).contains(&data.power[k]) => decimal(&mut out, data.power[k] as f32 / 1000.),
            Field::Temperature if data.temperature <= i32::MAX as u32 => decimal(&mut out, data.temperature as f32 / 256.),
            Field::State => { out.push(b'P'); number(&mut out, data.state); }
            _ => return None,
        }
        if q.units && !field.unit().is_empty() { out.push(b' '); out.extend(field.unit()); }
    }
    out.push(b'\n');
    Some(out)
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let Some(out) = args.get(1..).and_then(parse).and_then(report) else { cli::original(args) };
    let _ = sys::write_all(1, &out);
    0
}
