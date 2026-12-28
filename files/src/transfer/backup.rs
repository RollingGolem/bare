use super::*;

/// Renaming a backup must not invalidate the source or leave the destination in place.
pub fn safe(f: &Flags, src: &Path, s: &Stat, dst: &Path) -> bool {
    if f.mv && isdir(s) && dst.parent().stat(true).is_ok_and(|v| id(&v) == id(s)) { return false; }
    let Ok(d) = dst.stat(false) else { return true };
    if f.mv {
        if !src.parent().writable() { return false; }
        if isdir(s) || isdir(&d) {
            let (Some(a), Some(b)) = (src.resolved(), dst.resolved()) else { return false };
            let child = |x: &Path, y: &Path| x.name().strip_prefix(y.name()).is_some_and(|v| v.starts_with(b"/"));
            if child(&a, &b) || child(&b, &a) { return false; }
        }
    }
    if f.backup != Backup::Numbered {
        let b = dst.suffix(f.suffix);
        if let Ok(v) = b.stat(false) {
            if id(&v) == id(&d) { return false; }
            if !src.same_name(&b) && (id(&v) == id(s) || kind(&v) == SYM && b.stat(true).is_ok_and(|t| id(&t) == id(s))) { return false; }
        }
    }
    true
}

/// GNU ignores leading zeros. Increment digits in place, even past u64::MAX.
fn next(digits: &mut Vec<u8>) {
    for d in digits.iter_mut().rev() {
        if *d != b'9' { *d += 1; return; }
        *d = b'0';
    }
    digits.insert(0, b'1');
}

impl Run {
    pub fn backup_name(&self, dst: &Path) -> (Path, bool) {
        let simple = || (dst.suffix(self.f.suffix), false);
        if self.f.backup == Backup::Simple { return simple(); }
        let base = leaf(dst.name());
        let mut best = vec![];
        if let Ok(dir) = dst.parent().open(DIRECTORY, 0) {
            if let Ok(list) = sys::list(dir.0) {
                for (_, _, name) in sys::entries(&list) {
                    let Some(v) = name.strip_prefix(base).and_then(|v| v.strip_prefix(b".~")).and_then(|v| v.strip_suffix(b"~\0")) else { continue };
                    if (v.len(), v) > (best.len(), best.as_slice()) && !v.starts_with(b"0") && v.iter().all(u8::is_ascii_digit) { best = v.to_vec(); }
                }
            }
        }
        if best.is_empty() && self.f.backup == Backup::Existing { return simple(); }
        next(&mut best);
        (dst.suffix(&[b".~", &best[..], b"~"].concat()), true)
    }

    pub fn backup(&self, src: &Path, s: &Stat, dst: &Path, d: &Stat) -> Result<Path, ()> {
        let (b, numbered) = self.backup_name(dst);
        if self.f.backup != Backup::Numbered && src.same_name(&dst.suffix(self.f.suffix)) || !numbered && b.stat(false).is_ok_and(|v| id(&v) == id(s)) {
            return fail(&[b"backing up ", &dst.q(), b" might destroy source;  ", &src.q(), if self.f.mv { b" not moved" } else { b" not copied" }]);
        }
        if !dst.stat(false).is_ok_and(|v| id(&v) == id(d)) { return Err(dst.err(b"cannot backup", 116)); }
        dst.rename(&b, if numbered { NOREPLACE } else { 0 }).map_err(|e| dst.err(b"cannot backup", e))?;
        Ok(b)
    }

    pub fn restore(&mut self, b: &Path, dst: &Path) {
        // Do not replace an entry someone else may have created in the meantime.
        match b.rename(dst, NOREPLACE) {
            Ok(()) if self.f.verbose => self.out.put(&[&b.q()[..], b" -> ", &dst.q(), b" (unbackup)\n"].concat()),
            Err(e) => dst.err(b"cannot un-backup", e),
            _ => {}
        }
    }
}
