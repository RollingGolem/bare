// NVIDIA open-gpu-kernel-modules 620.85.02, Linux x86-64. nv-ioctl-numbers.h,
// nv_escape.h and nvos.h. Only the four query handles below live on this fd.
use super::{Arg, Field};
use bare::{fs::{self, Fd}, rt, sys};
use core::arch::x86_64::_mm_lfence;

fn node(path: &[u8], minor: u64) -> Option<Fd> {
    let fd = fs::open(fs::CWD, path, sys::O_RDONLY | 0o400000, 0).ok()?; // O_NOFOLLOW
    let s = fd.stat().ok()?;
    // The vendor tool requires read and write access. We only open for reading.
    (fs::kind(&s) == 0o020000 && s.rdev == (195 << 8 | minor)
        && sys::faccessat(fd.0, b"\0", 6, 0x1000) == 0).then_some(fd)
}

#[expect(unsafe_code, reason = "NVIDIA ioctl borrows the exact driver request struct")]
fn ioctl<T>(ctl: &Fd, nr: u8, data: &mut T) -> Option<()> {
    let request = 0xc0004600 | (size_of::<T>() << 16) | nr as usize; // _IOWR('F', nr, T)
    (unsafe { rt::call(16, ctl.0 as usize, request, data as *mut _ as usize, 0, 0, 0) } == 0).then_some(())
}

fn handle<T>(ctl: &Fd, client: u32, parent: u32, class: u32, params: &mut T) -> Option<u32> {
    #[repr(C)]
    struct Alloc { client: u32, parent: u32, new: u32, class: u32, params: usize, rights: usize, size: u32, flags: u32, status: u32, pad: u32 }
    let mut p = Alloc { client, parent, new: 0, class, params: params as *mut _ as usize, rights: 0, size: size_of::<T>() as u32, flags: 0, status: 0, pad: 0 };
    ioctl(ctl, 0x2b, &mut p)?; // NVOS64, generated handle, no extra rights
    (p.status == 0 && p.new != 0).then_some(p.new)
}

fn get<T>(ctl: &Fd, client: u32, object: u32, cmd: u32, params: &mut T) -> Option<()> {
    #[repr(C)]
    struct Control { client: u32, object: u32, cmd: u32, flags: u32, params: usize, size: u32, status: u32 }
    let mut p = Control { client, object, cmd, flags: 0, params: params as *mut _ as usize, size: size_of::<T>() as u32, status: 0 };
    ioctl(ctl, 0x2a, &mut p)?; // NVOS54
    (p.status == 0).then_some(())
}

fn memory(ctl: &Fd, client: u32, gpu: u32) -> Option<[u32; 4]> {
    // ctrl2080fb.h, FB_GET_INFO_V2. The heap excludes all firmware and driver reservations.
    let mut info = [0u32; 1 + 2 * 128];
    info[..7].copy_from_slice(&[3, 8, 0, 9, 0, 0x16, 0]); // TOTAL_RAM_SIZE, HEAP_SIZE, HEAP_FREE
    get(ctl, client, gpu, 0x20801303, &mut info)?;
    let [3, 8, total, 9, heap, 0x16, free, ..] = info else { return None };
    if heap == 0 || total == u32::MAX { return None; }
    Some([heap.checked_sub(free)?, free, total, total.checked_sub(heap)?].map(|kb| kb.div_ceil(1024)))
}

// cl00de.h, NV00DE_SHARED_DATA through instPowerUsage. No process samples.
const LEN: usize = 2520;
const CLOCK: u64 = 1;
const PERF: u64 = 2;
const POWER: u64 = 8;
const THERMAL: u64 = 16;

struct Page { base: usize, oldest: u64, newest: u64 }
impl Drop for Page {
    #[expect(unsafe_code, reason = "unmap the telemetry page owned by this handle")]
    fn drop(&mut self) { unsafe { rt::call(11, self.base, LEN, 0, 0, 0, 0); } }
}
impl Page {
    #[expect(unsafe_code, reason = "map the device telemetry page read-only")]
    fn open(ctl: &Fd, client: u32, gpu: u32, mut mask: u64) -> Option<Self> {
        let mut features = 0u32;
        get(ctl, client, gpu, 0x208001ea, &mut features)?; // RUSD_GET_SUPPORTED_FEATURES
        if features & 2 == 0 { return None; }
        let shared = handle(ctl, client, gpu, 0xde, &mut mask)?; // RM_USER_SHARED_DATA
        let fd = node(b"/dev/nvidiactl", 255)?;
        // nv_ioctl_nvos33_parameters_with_fd. Map the driver's system-memory telemetry read-only.
        #[repr(C)]
        struct Map { client: u32, gpu: u32, shared: u32, pad: u32, offset: u64, length: u64, address: u64, status: u32, flags: u32, fd: i32, tail: u32 }
        let mut p = Map { client, gpu, shared, pad: 0, offset: 0, length: LEN as u64, address: 0, status: 0, flags: 1, fd: fd.0, tail: 0 };
        ioctl(ctl, 0x4e, &mut p)?;
        if p.status != 0 || p.flags & 3 != 1 { return None; }
        let base = unsafe { rt::call(9, 0, LEN, 1, 1, fd.0 as usize, 0) }; // PROT_READ, MAP_SHARED
        (base > 0).then(|| Self { base: base as usize, oldest: u64::MAX, newest: 0 })
    }
    // RUSD_READ_DATA. A timestamp brackets each update, with a load fence on either side of the copy.
    #[expect(unsafe_code, reason = "the driver updates the aligned telemetry fields asynchronously")]
    fn sample<const N: usize>(&mut self, offset: usize) -> Option<[u32; N]> {
        if offset % 8 != 0 || offset > LEN - 8 || N > (LEN - 8 - offset) / 4 { return None; }
        let stamp = (self.base + offset) as *const u64;
        for _ in 0..10 {
            let time = unsafe { stamp.read_volatile() };
            if time == 0 { return None; }
            if time >= 0xff00_0000_0000_0000 { continue; }
            let data = unsafe {
                _mm_lfence();
                let value = stamp.add(1).cast::<[u32; N]>().read_volatile();
                _mm_lfence();
                value
            };
            if unsafe { stamp.read_volatile() } == time {
                self.oldest = self.oldest.min(time);
                self.newest = self.newest.max(time);
                return Some(data);
            }
        }
        None
    }
    // RUSD's shortest polling interval is 100 ms. The default on this board is 250 ms.
    fn fresh(&self, now: u64) -> bool {
        self.oldest <= self.newest && self.newest <= now
            && self.newest - self.oldest < 100_000_000 && now - self.oldest <= 250_000_000
    }
}

#[derive(Default)]
pub(super) struct Readings {
    pub memory: [u32; 4], pub utilization: [u32; 6], pub clocks: [u32; 3],
    pub power: [u32; 4], pub temperature: u32, pub state: u32,
}

pub(super) fn read(fields: &[(Arg, Field)]) -> Option<Readings> {
    let (mut fb, mut busy, mut state, mut power) = (false, false, false, [false; 4]);
    let mut mask = 0;
    for &(_, field) in fields {
        mask |= match field {
            Field::Memory(_) => { fb = true; 0 },
            Field::Busy(_) => { busy = true; PERF },
            Field::State => { state = true; PERF },
            Field::Power(k) => { power[k] = true; POWER },
            Field::Clock(_) => CLOCK, Field::Temperature => THERMAL, _ => 0,
        }
    }
    let mut out = Readings::default();
    let ctl = node(b"/dev/nvidiactl", 255)?;
    // Check again with the open control fd pinning the kernel module.
    if sys::read_file(b"/sys/module/nvidia/version").ok()?.trim_ascii() != super::DRIVER { return None; }
    let _board = node(b"/dev/nvidia0", 0)?;
    if mask == 0 && !fb { return Some(out); }

    let mut root = 0u32;
    let client = handle(&ctl, 0, 0, 0x41, &mut root)?; // NV01_ROOT_CLIENT
    if root != client { return None; }
    let mut ids = [u32::MAX; 32];
    get(&ctl, client, client, 0x201, &mut ids)?; // GPU_GET_ATTACHED_IDS
    if ids[0] == u32::MAX || ids[1] != u32::MAX { return None; }
    let mut info = [0u32; 8];
    info[0] = ids[0];
    get(&ctl, client, client, 0x205, &mut info)?; // GPU_GET_ID_INFO_V2
    let [_, flags, device, mut subdevice, _, _, index, _] = info;
    if device | subdevice | index != 0 || flags & 3 != 1 { return None; } // In use, no SLI.
    // NV0080_ALLOC_PARAMETERS. MULTIPLE_VASPACES forbids implicit GPU address spaces.
    #[repr(C)]
    #[derive(Default)]
    struct Device { id: u32, share: u32, target_client: u32, target_device: u32, flags: u32, pad: u32, va: [u64; 3], va_mode: u32, tail: u32 }
    let mut params = Device { id: device, va_mode: 2, ..Device::default() };
    let dev = handle(&ctl, client, client, 0x80, &mut params)?;
    let gpu = handle(&ctl, client, dev, 0x2080, &mut subdevice)?;
    if fb { out.memory = memory(&ctl, client, gpu)?; }
    if mask == 0 { return Some(out); }

    let mut page = Page::open(&ctl, client, gpu, mask)?;
    if mask & CLOCK != 0 {
        let clocks = page.sample::<6>(72)?;
        for (dst, &[mhz, khz]) in out.clocks.iter_mut().zip(clocks.as_chunks::<2>().0) {
            if mhz.checked_mul(1000) == Some(khz) { *dst = mhz; }
        }
    }
    if busy {
        let [gr, mem, enc, enc_us, dec, dec_us, jpeg, jpeg_us, ofa, ofa_us] = page.sample(1992)?;
        let engine = |busy, period| if period == 0 { u32::MAX } else { busy };
        out.utilization = [gr, mem, engine(enc, enc_us), engine(dec, dec_us), engine(jpeg, jpeg_us), engine(ofa, ofa_us)];
    }
    if state {
        let [state] = page.sample(2280)?;
        if !state.is_power_of_two() || state > 1 << 12 { return None; }
        out.state = state.trailing_zeros();
    }
    if power[2] || power[3] { [out.power[2], out.power[3]] = page.sample(2296)?; }
    if power[0] { [out.power[0]] = page.sample(2472)?; }
    if power[1] { [out.power[1]] = page.sample(2496)?; }
    if mask & THERMAL != 0 {
        [out.temperature] = page.sample(2312)?; // NvTemp, signed 24.8 Celsius
    }
    // ctrl2080tmr.h TIMER_GET_TIME. The GPU clock drifts from CLOCK_REALTIME.
    let mut now = 0u64;
    get(&ctl, client, gpu, 0x20800403, &mut now)?;
    page.fresh(now).then_some(out)
}
