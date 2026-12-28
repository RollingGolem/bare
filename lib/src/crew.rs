// Work shared by several threads whose output still comes in the order one thread would have given it.
// Each task owns a slot in a list that is in output order, and may put slots for further tasks behind its own.
// Whichever thread finishes the next slot in line passes its output on. The earliest task is always done first, and if too
// much waits for its turn, none that are later than all begun so far.
use crate::{prelude::*, thread::{self, Lock}};
use core::{ffi::c_void, ptr::null_mut, sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering::*}};

pub struct Slot<P> { done: AtomicBool, next: AtomicPtr<Slot<P>>, /** Its place in the output, and how much after it is its own to give away. If that runs out, places are equal and tasks done in some other order. */ at: u128, span: u128, piece: P }
fn slot<P: Default>(next: *mut Slot<P>, at: u128, span: u128) -> *mut Slot<P> { Box::into_raw(Box::new(Slot { at, span, done: AtomicBool::new(false), next: AtomicPtr::new(next), piece: P::default() })) }
pub trait Job: Sync + Sized + 'static {
    type Task;
    /// What a task leaves for the output.
    type Piece: Default;
    /// What each thread keeps between tasks.
    type Worker;
    fn crew(&self) -> &Crew<Self>;
    fn hire(&self) -> Self::Worker;
    fn run(&'static self, w: &mut Self::Worker, t: Self::Task, s: *mut Slot<Self::Piece>) -> Self::Piece;
    /// Takes the pieces, in order and one at a time.
    fn emit(&self, p: Self::Piece);
    /// Bytes a piece holds.
    fn size(p: &Self::Piece) -> usize;
}
pub struct Crew<J: Job> {
    cpus: usize, /** The earliest last, and the latest place begun. */ tasks: Lock<(Vec<(J::Task, *mut Slot<J::Piece>)>, u128)>, open: AtomicUsize, /** Changes when there are new tasks or none are left. */ news: AtomicU32, asleep: AtomicU32, threads: AtomicUsize,
    head: AtomicPtr<Slot<J::Piece>>, emitting: AtomicU32, /** Bytes that wait. */ held: AtomicUsize, /** Tasks that can't go on until it's their turn. */ urgent: AtomicU32, /** Changes with head. */ turn: AtomicU32, waiting: AtomicU32,
}
/// The most that may wait.
const ROOM: usize = 4 << 20;
unsafe impl<J: Job> Sync for Crew<J> {}
impl<J: Job> Crew<J> {
    pub fn new(cpus: usize) -> Self { Crew { cpus, tasks: Lock::new((vec![], 0)), open: AtomicUsize::new(0), news: AtomicU32::new(0), asleep: AtomicU32::new(0), threads: AtomicUsize::new(1), head: AtomicPtr::new(null_mut()), emitting: AtomicU32::new(0), held: AtomicUsize::new(0), urgent: AtomicU32::new(0), turn: AtomicU32::new(0), waiting: AtomicU32::new(0) } }
    pub fn alone(&self) -> bool { self.cpus < 2 }
    /// Does the first task and everything that comes from it, on as many threads as it takes.
    pub fn work(&self, j: &'static J, w: &mut J::Worker, first: J::Task) {
        let s = slot(null_mut(), 0, u128::MAX);
        self.head.store(s, Relaxed);
        self.open.store(1, Relaxed);
        let p = j.run(w, first, s);
        self.close(j, s, p);
        self.go(j, w, true);
    }
    /// Does tasks until none are left, or as a helper for ever.
    fn go(&self, j: &'static J, w: &mut J::Worker, main: bool) {
        loop {
            let news = self.news.load(Acquire);
            let turn = self.turn.load(Acquire);
            let full = self.held.load(Relaxed) > ROOM || self.urgent.load(Relaxed) > 0;
            let (task, more) = self.tasks.with(|q| {
                let Some(t) = q.0.last() else { return (None, 0) };
                let at = unsafe { (*t.1).at };
                if full && t.1 != self.head.load(Relaxed) && (at > q.1 || self.held.load(Relaxed) > 2 * ROOM) { return (None, usize::MAX); }
                q.1 = q.1.max(at);
                (q.0.pop(), q.0.len())
            });
            if more == usize::MAX { self.pause(turn); continue; }
            if let Some((t, s)) = task {
                if more > 1 && self.asleep.load(Relaxed) == 0 { self.grow(j); }
                let p = j.run(w, t, s);
                self.close(j, s, p);
                continue;
            }
            if main && self.open.load(Acquire) == 0 { return; }
            // Others may be about to find more.
            for _ in 0..50 { for _ in 0..20 { core::hint::spin_loop(); } if self.news.load(Relaxed) != news { break; } }
            if self.news.load(Relaxed) != news { continue; }
            self.asleep.fetch_add(1, SeqCst);
            thread::wait(&self.news, news);
            self.asleep.fetch_sub(1, SeqCst);
        }
    }
    #[cold]
    fn grow(&self, j: &'static J) {
        extern "C" fn go<J: Job>(j: *mut c_void) { let j: &'static J = unsafe { &*(j as *const J) }; let mut w = j.hire(); j.crew().go(j, &mut w, false) }
        if self.threads.fetch_add(1, Relaxed) >= self.cpus || !thread::spawn(go::<J>, j as *const J as *mut c_void) { self.threads.fetch_sub(1, Relaxed); }
    }
    fn close(&self, j: &J, s: *mut Slot<J::Piece>, p: J::Piece) {
        self.held.fetch_add(J::size(&p), Relaxed);
        unsafe { (*s).piece = p; (*s).done.store(true, Release); }
        self.drain(j, || ());
        if self.open.fetch_sub(1, AcqRel) == 1 { self.news.fetch_add(1, Release); thread::wake(&self.news, u32::MAX >> 1); }
    }
    /// Whoever comes first passes output on, also for those who come meanwhile.
    fn drain(&self, j: &J, extra: impl FnOnce()) {
        let mut seen = self.emitting.fetch_add(1, AcqRel) + 1;
        if seen != 1 { return; }
        extra();
        loop {
            loop {
                let h = self.head.load(Relaxed);
                if h.is_null() || !unsafe { (*h).done.load(Acquire) } { break; }
                let s = unsafe { Box::from_raw(h) };
                self.head.store(s.next.load(Relaxed), Relaxed);
                let left = self.held.fetch_sub(J::size(&s.piece), Relaxed) - J::size(&s.piece);
                j.emit(s.piece);
                self.turn.fetch_add(1, SeqCst);
                // Not for every step: there has to be room again, or something for one of them to do.
                if self.waiting.load(SeqCst) > 0 && (left < ROOM / 2 || self.urgent.load(Relaxed) > 0 || !self.head.load(Relaxed).is_null() && !unsafe { (*self.head.load(Relaxed)).done.load(Acquire) }) { thread::wake(&self.turn, u32::MAX >> 1); }
            }
            match self.emitting.compare_exchange(seen, 0, AcqRel, Acquire) { Ok(_) => return, Err(n) => seen = n }
        }
    }
    fn pause(&self, turn: u32) { self.waiting.fetch_add(1, SeqCst); thread::wait(&self.turn, turn); self.waiting.fetch_sub(1, SeqCst); }
    /// Lets a running task pass on what it has so far, if it's next in line. With `must` it waits until it is,
    /// unless what comes before hasn't begun.
    pub fn early(&self, j: &J, s: *mut Slot<J::Piece>, must: bool, mut f: impl FnMut()) {
        let mut done = false;
        if must { self.urgent.fetch_add(1, SeqCst); }
        loop {
            let turn = self.turn.load(SeqCst);
            self.drain(j, || if self.head.load(Relaxed) == s { f(); done = true; });
            let h = self.head.load(Relaxed);
            if done || !must || h != s && self.tasks.with(|q| q.0.iter().any(|t| t.1 == h)) { break; }
            // Next in line already, but another thread was writing.
            if h == s { core::hint::spin_loop(); } else { self.pause(turn); }
        }
        if must { self.urgent.fetch_sub(1, SeqCst); self.turn.fetch_add(1, SeqCst); thread::wake(&self.turn, u32::MAX >> 1); }
    }
    /// Queues tasks whose output comes after that of the running task with the slot `own`.
    pub fn queue(&self, tasks: Vec<J::Task>, own: *mut Slot<J::Piece>) {
        let n = tasks.len();
        if n == 0 { return; }
        let mut q = Vec::with_capacity(n);
        let first = unsafe {
            let mut next = (*own).next.load(Relaxed);
            let step = (*own).span / (n as u128 + 1);
            for (i, t) in tasks.into_iter().enumerate().rev() { next = slot(next, (*own).at + step * (i as u128 + 1), step.saturating_sub(1)); q.push((t, next)); }
            (*own).next.store(next, Relaxed);
            (*own).span = step.saturating_sub(1);
            (*next).at
        };
        self.open.fetch_add(n, Relaxed);
        // Everything else comes before or after all of them.
        self.tasks.with(|t| { let k = t.0.partition_point(|x| unsafe { (*x.1).at } > first); t.0.splice(k..k, q); });
        self.news.fetch_add(1, SeqCst);
        if self.asleep.load(SeqCst) > 0 { thread::wake(&self.news, n as u32); }
    }
}
