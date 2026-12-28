// Work shared by several threads whose output still comes in the order one thread would have given it.
// Each task owns a slot in a list that is in output order, and may put slots for further tasks behind its own.
// Whichever thread finishes the next slot in line passes its output on. The earliest task is always done first, and if too
// much waits for its turn, none that are later than all begun so far.
#![forbid(unsafe_code)]
use crate::{prelude::*, thread::{self, Lock}};
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};

const END: usize = usize::MAX;
/// A worker may insert children after its slot until it hands the result back.
pub struct Slot { index: usize, at: u128, span: u128 }
struct Link<P> { next: usize, piece: Option<P> }
struct Queue<J: Job> {
    tasks: Vec<(J::Task, Slot)>,
    latest: u128,
    links: Vec<Link<J::Piece>>,
    head: usize,
    free: usize,
}
impl<J: Job> Queue<J> {
    fn slot(&mut self, next: usize, at: u128, span: u128) -> Slot {
        let index = self.free;
        if index == END {
            self.links.push(Link { next, piece: None });
            return Slot { index: self.links.len() - 1, at, span };
        }
        self.free = core::mem::replace(&mut self.links[index].next, next);
        Slot { index, at, span }
    }
    fn take(&mut self) -> Option<(J::Piece, bool)> {
        let link = self.links.get_mut(self.head)?;
        let piece = link.piece.take()?;
        let head = core::mem::replace(&mut link.next, self.free);
        self.free = core::mem::replace(&mut self.head, head);
        Some((piece, self.links.get(head).is_some_and(|h| h.piece.is_none())))
    }
}
pub trait Job: Sync + Sized + 'static {
    type Task: Send;
    /// What a task leaves for the output.
    type Piece: Send;
    /// What each thread keeps between tasks.
    type Worker;
    fn crew(&self) -> &Crew<Self>;
    fn hire(&self) -> Self::Worker;
    fn run(&'static self, w: &mut Self::Worker, t: Self::Task, s: &mut Slot) -> Self::Piece;
    /// Takes the pieces, in order and one at a time.
    fn emit(&self, p: Self::Piece);
    /// Bytes a piece holds.
    fn size(p: &Self::Piece) -> usize;
}
pub struct Crew<J: Job> {
    cpus: usize, /** The earliest last, and the latest place begun. */ queue: Lock<Queue<J>>, open: AtomicUsize, /** Changes when there are new tasks or none are left. */ news: AtomicU32, asleep: AtomicU32, threads: AtomicUsize,
    emitting: AtomicU32, /** Bytes that wait. */ held: AtomicUsize, /** Tasks that can't go on until it's their turn. */ urgent: AtomicU32, /** Changes with head. */ turn: AtomicU32, waiting: AtomicU32,
}
/// The most that may wait.
const ROOM: usize = 4 << 20;
impl<J: Job> Crew<J> {
    pub fn new(cpus: usize) -> Self { Crew { cpus, queue: Lock::new(Queue { tasks: vec![], latest: 0, links: vec![], head: END, free: END }), open: AtomicUsize::new(0), news: AtomicU32::new(0), asleep: AtomicU32::new(0), threads: AtomicUsize::new(1), emitting: AtomicU32::new(0), held: AtomicUsize::new(0), urgent: AtomicU32::new(0), turn: AtomicU32::new(0), waiting: AtomicU32::new(0) } }
    pub fn alone(&self) -> bool { self.cpus < 2 }
    /// Does the first task and everything that comes from it, on as many threads as it takes.
    pub fn work(&self, j: &'static J, w: &mut J::Worker, first: J::Task) {
        let mut s = self.queue.with(|q| {
            let s = q.slot(END, 0, u128::MAX);
            q.head = s.index;
            q.latest = 0;
            s
        });
        self.open.store(1, Relaxed);
        let p = j.run(w, first, &mut s);
        self.close(j, s, p);
        self.go(j, w, true);
    }
    /// Does tasks until none are left, or as a helper for ever.
    fn go(&self, j: &'static J, w: &mut J::Worker, main: bool) {
        loop {
            let news = self.news.load(Acquire);
            let turn = self.turn.load(Acquire);
            let full = self.held.load(Relaxed) > ROOM || self.urgent.load(Relaxed) > 0;
            let (task, more) = self.queue.with(|q| {
                let Some(t) = q.tasks.last() else { return (None, 0) };
                let at = t.1.at;
                if full && t.1.index != q.head && (at > q.latest || self.held.load(Relaxed) > 2 * ROOM) { return (None, usize::MAX); }
                q.latest = q.latest.max(at);
                (q.tasks.pop(), q.tasks.len())
            });
            if more == usize::MAX { self.pause(turn); continue; }
            if let Some((t, mut s)) = task {
                if more > 1 && self.asleep.load(Relaxed) == 0 { self.grow(j); }
                let p = j.run(w, t, &mut s);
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
        fn go<J: Job>(j: &'static J) { let mut w = j.hire(); j.crew().go(j, &mut w, false) }
        if self.threads.fetch_add(1, Relaxed) >= self.cpus || !thread::spawn(go::<J>, j) { self.threads.fetch_sub(1, Relaxed); }
    }
    fn close(&self, j: &J, s: Slot, p: J::Piece) {
        self.held.fetch_add(J::size(&p), Relaxed);
        let first = self.queue.with(|q| {
            q.links[s.index].piece = Some(p);
            q.head == s.index
        });
        if first { self.drain(j, || ()); }
        if self.open.fetch_sub(1, AcqRel) == 1 { self.news.fetch_add(1, Release); thread::wake(&self.news, u32::MAX >> 1); }
    }
    /// Whoever comes first passes output on, also for those who come meanwhile.
    fn drain(&self, j: &J, extra: impl FnOnce()) {
        let mut seen = self.emitting.fetch_add(1, AcqRel) + 1;
        if seen != 1 { return; }
        extra();
        loop {
            while let Some((piece, pending)) = self.queue.with(Queue::take) {
                let bytes = J::size(&piece);
                let left = self.held.fetch_sub(bytes, Relaxed) - bytes;
                j.emit(piece);
                self.turn.fetch_add(1, SeqCst);
                // Not for every step: there has to be room again, or something for one of them to do.
                if self.waiting.load(SeqCst) > 0 && (left < ROOM / 2 || self.urgent.load(Relaxed) > 0 || pending) { thread::wake(&self.turn, u32::MAX >> 1); }
            }
            match self.emitting.compare_exchange(seen, 0, AcqRel, Acquire) { Ok(_) => return, Err(n) => seen = n }
        }
    }
    fn pause(&self, turn: u32) { self.waiting.fetch_add(1, SeqCst); thread::wait(&self.turn, turn); self.waiting.fetch_sub(1, SeqCst); }
    /// Lets a running task pass on what it has so far, if it's next in line. With `must` it waits until it is,
    /// unless what comes before hasn't begun.
    pub fn early(&self, j: &J, s: &Slot, must: bool, mut f: impl FnMut()) {
        let mut done = false;
        if must { self.urgent.fetch_add(1, SeqCst); }
        loop {
            let turn = self.turn.load(SeqCst);
            self.drain(j, || if self.queue.with(|q| q.head == s.index) { f(); done = true; });
            let h = self.queue.with(|q| q.head);
            if done || !must || h != s.index && self.queue.with(|q| q.tasks.iter().any(|t| t.1.index == h)) { break; }
            // Next in line already, but another thread was writing.
            if h == s.index { core::hint::spin_loop(); } else { self.pause(turn); }
        }
        if must { self.urgent.fetch_sub(1, SeqCst); self.turn.fetch_add(1, SeqCst); thread::wake(&self.turn, u32::MAX >> 1); }
    }
    /// Queues tasks whose output comes after that of the running task with the slot `own`.
    pub fn queue(&self, tasks: Vec<J::Task>, own: &mut Slot) {
        let n = tasks.len();
        if n == 0 { return; }
        self.open.fetch_add(n, Relaxed);
        let step = own.span / (n as u128 + 1);
        own.span = step.saturating_sub(1);
        self.queue.with(|q| {
            let mut next = q.links[own.index].next;
            let k = q.tasks.partition_point(|x| x.1.at > own.at + step);
            // Tasks are popped from the end. Their links run in output order.
            let mut jobs = core::mem::take(&mut q.tasks);
            jobs.splice(k..k, tasks.into_iter().enumerate().rev().map(|(i, task)| {
                let child = q.slot(next, own.at + step * (i as u128 + 1), own.span);
                next = child.index;
                (task, child)
            }));
            q.links[own.index].next = next;
            q.tasks = jobs;
        });
        self.news.fetch_add(1, SeqCst);
        if self.asleep.load(SeqCst) > 0 { thread::wake(&self.news, n as u32); }
    }
}
