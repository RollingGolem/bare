// The JIT increments the first word of every heap value. A variable number
// of tuple items or object fields follow the header in the same allocation.
use super::{over, retain};
use core::{alloc::Layout, cell::Cell, marker::PhantomData, ptr::{self, NonNull}};

#[repr(C, align(8))]
struct Header<H> { n: Cell<u32>, len: u32, value: H }
#[repr(transparent)]
pub struct Block<H, T>(NonNull<Header<H>>, PhantomData<T>);

const _: () = assert!(core::mem::offset_of!(Header<u64>, len) == 4);
impl<H, T> Block<H, T> {
    pub const BODY: usize = core::mem::offset_of!(Header<H>, value);
    pub const START: usize = size_of::<Header<H>>();
    fn layout(len: usize) -> Layout {
        const { assert!(align_of::<Header<H>>() >= align_of::<T>()); }
        Layout::new::<Header<H>>().extend(Layout::array::<T>(len).unwrap()).unwrap().0
    }
    #[inline(always)]
    #[expect(unsafe_code, reason = "allocate the JIT header and variable-length tail together")]
    pub(super) fn with_tail(value: H, len: usize, mut make: impl FnMut(usize) -> T) -> Self {
        let n = len.try_into().unwrap_or_else(|_| over("a huge value"));
        // No block escapes until the header and all len aligned slots exist.
        let p = unsafe { alloc::alloc::alloc(Self::layout(len)) }.cast::<Header<H>>();
        let p = NonNull::new(p).unwrap_or_else(|| over("too little memory"));
        unsafe {
            p.write(Header { n: Cell::new(1), len: n, value });
            let items = p.add(1).cast::<T>();
            for i in 0..len { items.add(i).write(make(i)); }
        }
        Self(p, PhantomData)
    }
    #[expect(unsafe_code, reason = "borrow the shared header for the lifetime of a counted owner")]
    fn header(&self) -> &Header<H> { unsafe { self.0.as_ref() } }
    pub fn value(&self) -> &H { &self.header().value }
    pub fn addr(&self) -> usize { self.0.addr().get() }
    #[expect(unsafe_code, reason = "the initialized tail follows the header in the same allocation")]
    pub fn items(&self) -> &[T] {
        // Neither the allocation nor len changes while any reference lives.
        unsafe { core::slice::from_raw_parts(self.0.add(1).cast().as_ptr(), self.header().len as usize) }
    }
    pub fn is(&self, other: &Self) -> bool { self.0 == other.0 }
    pub fn alone(&self) -> bool { self.header().n.get() == 1 }
    #[expect(unsafe_code, reason = "the sole owner may mutate the disjoint header and tail")]
    pub fn unique(&mut self) -> Option<(&mut H, &mut [T])> {
        if !self.alone() { return None; }
        // The counted owner has exclusive access. The initialized tail
        // starts beyond the header, with the alignment checked by layout.
        unsafe {
            let items = self.0.add(1).cast::<T>().as_ptr();
            let h = self.0.as_mut();
            Some((&mut h.value, core::slice::from_raw_parts_mut(items, h.len as usize)))
        }
    }
}
impl<H> Block<H, ()> {
    pub fn new(v: H) -> Self { Self::with_tail(v, 0, |_| ()) }
}
impl<H> core::ops::Deref for Block<H, ()> { type Target = H; fn deref(&self) -> &H { self.value() } }
impl<H, T> Clone for Block<H, T> {
    #[inline(always)]
    fn clone(&self) -> Self { retain(&self.header().n); Self(self.0, PhantomData) }
}
impl<H, T> Drop for Block<H, T> {
    #[expect(unsafe_code, reason = "the last owner destroys the header and tail and releases their allocation")]
    fn drop(&mut self) {
        let h = self.header();
        h.n.set(h.n.get() - 1);
        if h.n.get() != 0 { return; }
        let len = h.len as usize;
        // Last owner. Drop the initialized tail and header exactly once.
        unsafe {
            ptr::drop_in_place(ptr::slice_from_raw_parts_mut(self.0.add(1).cast::<T>().as_ptr(), len));
            self.0.drop_in_place();
            alloc::alloc::dealloc(self.0.cast().as_ptr(), Self::layout(len));
        }
    }
}
