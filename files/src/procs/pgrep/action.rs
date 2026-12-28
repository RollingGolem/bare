// Keep each selected process pinned from before inspection through delivery.
use super::*;

pub(super) struct Target {
    pub pid: u32, pub name: Vec<u8>, fd: i32,
}
impl Drop for Target { fn drop(&mut self) { unsafe { sys::close(self.fd); } } }
impl Target {
    pub fn open(pid: u32, args: Args) -> Option<Self> {
        if pid == 0 || pid > i32::MAX as u32 { return None; }
        let fd = unsafe { rt::call(434, pid as usize, 0, 0, 0, 0, 0) } as i32;
        match fd {
            -3 => None,
            ..=-1 => cli::original(args),
            _ => Some(Self { pid, name: vec![], fd }),
        }
    }
    fn wait(&self) -> bool {
        let mut p = sys::Pollfd { fd: self.fd, events: 1, revents: 0 };
        loop {
            if unsafe { sys::poll(&mut p, 1, -1) } > 0 { return p.revents & (1 | 16) != 0; }
            if sys::errno() != 4 { say(&[b"poll failed: ", &sys::strerr(sys::errno())]); return false; }
        }
    }
}

#[derive(Default)]
pub(super) struct Action {
    pub signal: i32, pub echo: bool, pub queue: Option<i32>, pub release: bool, pub targets: Vec<Target>,
}
impl Action {
    pub fn finish(self, count: bool) -> i32 {
        let mut out = cli::Out::new();
        let mut success = false;
        if tool() == b"pidwait" {
            if count { out.put(format!("{}\n", self.targets.len()).as_bytes()); }
            if self.echo {
                for t in &self.targets {
                    out.put(b"waiting for "); out.put(&t.name); out.put(format!(" (pid {})\n", t.pid).as_bytes());
                }
            }
            out.flush();
            for t in self.targets { success |= t.wait(); }
            return i32::from(!success);
        }
        // Linux x86-64 siginfo_t with SI_QUEUE and the sending process's real IDs.
        let mut info = [0u64; 16];
        let ptr = if let Some(value) = self.queue {
            info[0] = self.signal as u32 as u64;
            info[1] = u32::MAX as u64;
            info[2] = unsafe { (sys::getuid() as u64) << 32 | sys::getpid() as u64 };
            info[3] = value as u32 as u64;
            info.as_ptr() as usize
        } else { 0 };
        let mut failed = false;
        for t in &self.targets {
            let r = unsafe { rt::call(424, t.fd as usize, self.signal as usize, ptr, 0, 0, 0) };
            if r < 0 {
                if r != -3 { say(&[format!("killing pid {} failed: ", t.pid).as_bytes(), &sys::strerr(-r as i32)]); }
                continue;
            }
            success = true;
            if self.echo { out.put(&t.name); out.put(format!(" killed (pid {})\n", t.pid).as_bytes()); }
            if self.release {
                let r = unsafe { rt::call(448, t.fd as usize, 0, 0, 0, 0, 0) };
                if r < 0 && r != -3 {
                    say(&[format!("pid {} killed, but process_mrelease failed: ", t.pid).as_bytes(), &sys::strerr(-r as i32)]);
                    failed = true;
                }
            }
        }
        if count { out.put(format!("{}\n", self.targets.len()).as_bytes()); }
        out.flush();
        i32::from(failed || !success)
    }
}
