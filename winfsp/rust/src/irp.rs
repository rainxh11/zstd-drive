//! DriverContext[2] and FSP_ENTER_MJ. Work queue retries bypass fresh dispatch.
use core::{
    mem::MaybeUninit,
    ptr::{self, NonNull},
};

pub const READ: u8 = 3;
pub const WRITE: u8 = 4;
pub const FAST_IO: usize = 4;
pub const MAX_MARKER: usize = 0xffff;

/// Only the driver-owned overlay is exposed here. The surrounding storage
/// remains opaque and may contain uninitialized bytes. Verified by the x64 probe.
#[repr(C, align(16))]
pub struct Irp {
    pub before: [MaybeUninit<u8>; 120],
    pub context: [MaybeUninit<*mut ()>; 4],
    pub after: [MaybeUninit<u8>; 56],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(transparent)]
pub struct Locks(u8);
impl Locks {
    pub const NONE: Self = Self(0);
    pub const MAIN: Self = Self(1);
    pub const PAGING: Self = Self(2);
    pub const FULL: Self = Self(3);
    pub fn from_bits(bits: u8) -> Option<Self> {
        (bits <= 3).then_some(Self(bits))
    }
    pub fn bits(self) -> u8 {
        self.0
    }
    pub fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    pub fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

/// Supply the header first. Access the stack location and flags only after
/// checking that this is a real IRP with a valid current stack location.
pub struct Header {
    pub kind: i16,
    pub current: i8,
    pub count: i8,
}

pub struct Node {
    pub address: NonNull<()>,
    pub kind: i16,
}

#[derive(Clone, Copy)]
pub enum Parent {
    Unrelated,
    Marker(Locks),
    SameNode { held: Locks, inherited: Locks },
}
impl Parent {
    pub fn classify(
        value: usize,
        system_range: usize,
        current: Option<Node>,
        header: impl FnOnce() -> Header,
        outer_node: impl FnOnce() -> Option<NonNull<()>>,
        flags: impl FnOnce() -> (Locks, Locks),
    ) -> Self {
        if let Some(marker) = Self::marker(value) {
            return marker;
        }
        if value < system_range {
            return Self::Unrelated;
        }
        let h = header();
        if h.kind != 6 || h.current <= 0 || h.current > h.count {
            return Self::Unrelated;
        }
        let Some(node) = current else {
            return Self::Unrelated;
        };
        if node.kind != 0x425a || outer_node() != Some(node.address) {
            return Self::Unrelated;
        }
        let (held, inherited) = flags();
        Self::SameNode { held, inherited }
    }
    pub fn marker(value: usize) -> Option<Self> {
        match value {
            0 => Some(Self::Unrelated),
            FAST_IO => Some(Self::Marker(Locks::MAIN)),
            1..=MAX_MARKER => Some(Self::Marker(Locks::FULL)),
            _ => None,
        }
    }
    fn inherited(self) -> Locks {
        match self {
            Self::Unrelated => Locks::NONE,
            Self::Marker(locks) => locks,
            Self::SameNode { held, inherited } => held.union(inherited),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ContextError {
    Misaligned,
    AlreadyInstalled,
    AlreadyHeld,
    NotHeld,
}

/// Exclusive access ends before an IRP is published to a queue or completed.
/// This represents only the tagged slot. It cannot drop a request implicitly.
pub struct Context<'a>(&'a mut *mut ());

impl<'a> Context<'a> {
    /// After the MUP bypass, the fresh read/write entry must *write* this
    /// field even if its prior contents are uninitialized or point at old work.
    pub fn dispatch(major: u8, slot: &'a mut MaybeUninit<*mut ()>, parent: Parent) -> Option<Self> {
        if !matches!(major, READ | WRITE) {
            return None;
        }
        let mut result = Self(slot.write(ptr::null_mut()));
        let flags = parent.inherited();
        result.inherit(flags);
        Some(result)
    }

    fn inherit(&mut self, flags: Locks) {
        *self.0 = self
            .0
            .map_addr(|addr| (addr & !12) | ((flags.bits() as usize) << 2));
    }

    /// Only for an already initialized slot when a queued transfer resumes.
    pub fn retry(initialized: &'a mut *mut ()) -> Self {
        Self(initialized)
    }
    pub fn request(&self) -> Option<NonNull<()>> {
        NonNull::new(self.0.map_addr(|addr| addr & !15))
    }
    pub fn held(&self) -> Locks {
        Locks((self.0.addr() & 3) as u8)
    }
    /// The raw two-bit setter used when restoring saved lock state.
    pub fn set_held(&mut self, locks: Locks) {
        *self.0 = self.0.map_addr(|a| (a & !3) | locks.bits() as usize);
    }
    pub fn inherited(&self) -> Locks {
        Locks(((self.0.addr() >> 2) & 3) as u8)
    }
    pub fn install(&mut self, request: NonNull<()>) -> Result<(), ContextError> {
        if request.addr().get() & 15 != 0 {
            return Err(ContextError::Misaligned);
        }
        if self.request().is_some() {
            return Err(ContextError::AlreadyInstalled);
        }
        let tags = self.0.addr() & 15;
        *self.0 = request.as_ptr().map_addr(|addr| addr | tags);
        Ok(())
    }
    pub fn take(&mut self) -> Option<NonNull<()>> {
        let request = self.request();
        *self.0 = ptr::without_provenance_mut(self.0.addr() & 15);
        request
    }
    pub fn required(&self, requested: Locks) -> Locks {
        requested.without(self.inherited())
    }
    pub fn acquired(&mut self, requested: Locks) -> Result<(), ContextError> {
        let new = self.required(requested);
        if self.held().0 & new.0 != 0 {
            return Err(ContextError::AlreadyHeld);
        }
        self.set_held(self.held().union(new));
        Ok(())
    }
    pub fn released(&mut self, requested: Locks) -> Result<(), ContextError> {
        let old = self.required(requested);
        if old.without(self.held()) != Locks::NONE {
            return Err(ContextError::NotHeld);
        }
        self.set_held(self.held().without(old));
        Ok(())
    }
}
