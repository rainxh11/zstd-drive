//! NTSTATUS rules in driver.h, iop.c and flush.c.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(transparent)]
pub struct Status(pub u32);
pub const SUCCESS: Status = Status(0);
pub const PENDING: Status = Status(0x103);
pub const BUFFER_OVERFLOW: Status = Status(0x80000005);
pub const INVALID_DEVICE_REQUEST: Status = Status(0xc0000010);
pub const INVALID_PARAMETER: Status = Status(0xc000000d);
pub const END_OF_FILE: Status = Status(0xc0000011);
pub const BUFFER_TOO_SMALL: Status = Status(0xc0000023);
pub const INSUFFICIENT_RESOURCES: Status = Status(0xc000009a);
pub const INTERNAL_ERROR: Status = Status(0xc00000e5);
pub const CANCELLED: Status = Status(0xc0000120);
pub const POST: Status = Status(0x20000000);
pub const BEST_EFFORT: Status = Status(0x20000001);
const IGNORE: u32 = 0x10000000;

#[derive(Debug, PartialEq, Eq)]
pub enum Exit {
    HandedOff(Status),
    Post { best_effort: bool },
    Complete(Status),
}
impl Status {
    pub fn success(self) -> bool {
        self.0 as i32 >= 0
    }
    pub fn from_reply(raw: u32) -> Self {
        if raw == PENDING.0 || raw & (POST.0 | IGNORE) != 0 {
            INTERNAL_ERROR
        } else {
            Self(raw)
        }
    }
    pub fn exit(self) -> Exit {
        match self {
            s if s == PENDING || s.0 & IGNORE != 0 => Exit::HandedOff(Status(s.0 & !IGNORE)),
            POST | BEST_EFFORT => Exit::Post {
                best_effort: self == BEST_EFFORT,
            },
            s if s.0 & POST.0 != 0 => Exit::Complete(INTERNAL_ERROR),
            s => Exit::Complete(s),
        }
    }
    pub fn information(self, value: usize) -> usize {
        match self.0 {
            0 | 0x104 | 0x108 | 0x80000005 | 0xc0000043 => value,
            _ => 0,
        }
    }
    pub fn flush(self, kernel: Self) -> Self {
        if !self.success() {
            self
        } else if !kernel.success() {
            kernel
        } else {
            SUCCESS
        }
    }
}
