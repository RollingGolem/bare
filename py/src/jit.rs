// Nothing yet.
use crate::{code::Code, val::V};
pub const LOOPS: u16 = 65535;
#[derive(Default)]
pub struct State;
impl State { #[inline(always)] pub fn ready(&self) -> Option<fn(*mut V) -> V> { None } }
pub fn called(_: &'static Code, _: *mut V) {}
pub fn loop_at(_: &'static Code, _: *mut V, pc: usize) -> usize { pc + 1 }
