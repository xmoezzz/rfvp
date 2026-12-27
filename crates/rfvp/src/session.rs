// SPDX-License-Identifier: MPL-2.0
//! A legacy static name with one owned value per fixed session thread.
use alloc::rc::Rc;
use core::{
    cell::RefCell,
    marker::PhantomData,
    ops::{Deref, DerefMut},
};
use host_std::thread::LocalKey;
pub struct SessionMutex<T: 'static>(&'static LocalKey<RefCell<Option<T>>>);
impl<T> SessionMutex<T> {
    pub const fn new(key: &'static LocalKey<RefCell<Option<T>>>) -> Self {
        Self(key)
    }
    pub fn lock(&self) -> Result<SessionGuard<T>, ()> {
        self.0.with(|s| {
            s.borrow_mut()
                .take()
                .map(|value| SessionGuard {
                    key: self.0,
                    value: Some(value),
                    owner: PhantomData,
                })
                .ok_or(())
        })
    }
}
pub struct SessionGuard<T: 'static> {
    key: &'static LocalKey<RefCell<Option<T>>>,
    value: Option<T>,
    owner: PhantomData<Rc<()>>,
}
impl<T> Deref for SessionGuard<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.value.as_ref().unwrap()
    }
}
impl<T> DerefMut for SessionGuard<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.value.as_mut().unwrap()
    }
}
impl<T> Drop for SessionGuard<T> {
    fn drop(&mut self) {
        self.key.with(|s| *s.borrow_mut() = self.value.take());
    }
}

// Old syscalls refer to thread-local slots. Swap the whole value at entry
// and restore it on return, including unwinding and nested host callbacks.
use alloc::{boxed::Box, vec::Vec};
use core::cell::Cell;

#[derive(Default)]
pub(crate) struct Context(Vec<Box<dyn Fn()>>);

impl Context {
    pub(crate) fn new() -> Rc<Self> {
        let mut ctx = Self::default();
        crate::script::global::register_session(&mut ctx);
        crate::subsystem::components::syscalls::legacy::register_session(&mut ctx);
        crate::subsystem::components::syscalls::utils::register_session(&mut ctx);
        crate::platform_time::register_session(&mut ctx);
        crate::platform_random::register_session(&mut ctx);
        Rc::new(ctx)
    }

    pub(crate) fn slot<T: Default + 'static>(
        &mut self,
        key: &'static LocalKey<RefCell<Option<T>>>,
    ) {
        let stored = RefCell::new(Some(T::default()));
        self.0
            .push(Box::new(move || key.with(|cell| cell.swap(&stored))));
    }

    pub(crate) fn counter(&mut self, key: &'static LocalKey<Cell<u64>>, initial: u64) {
        let stored = Cell::new(initial);
        self.0
            .push(Box::new(move || key.with(|cell| cell.swap(&stored))));
    }

    pub(crate) fn enter(self: &Rc<Self>) -> Active {
        for swap in &self.0 {
            swap();
        }
        Active(self.clone())
    }
}

pub(crate) struct Active(Rc<Context>);
impl Drop for Active {
    fn drop(&mut self) {
        for swap in self.0 .0.iter().rev() {
            swap();
        }
    }
}

#[test]
fn interleaved_sessions_restore_clock_rng_and_vm_globals() {
    use crate::script::{global::GLOBAL, Variant};
    let a = Context::new();
    let b = Context::new();
    let _guard = a.enter();
    let first = crate::platform_random::next_u32();
    crate::platform_time::set_host_time_us(5000);
    GLOBAL.lock().unwrap().init_with(4, 2);
    GLOBAL.lock().unwrap().set(5, Variant::Int(42));
    {
        let _nested = b.enter();
        assert_eq!(crate::platform_random::next_u32(), first);
        assert_eq!(GLOBAL.lock().unwrap().non_volatile_count(), 0);
        crate::platform_time::set_host_time_us(1);
    }
    assert_eq!(GLOBAL.lock().unwrap().get_int_var(1), 42);
    let before = crate::platform_time::Instant::now();
    crate::platform_time::set_host_time_us(5010);
    assert_eq!(before.elapsed().as_micros(), 10);
}
