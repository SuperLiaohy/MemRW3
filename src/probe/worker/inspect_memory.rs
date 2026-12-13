//! Constrain memory access initiated by DWARF expressions while unwinding an
//! Agent-provided program. Never service writes through the inspection adapter.
use probe_rs::{Error, MemoryInterface};
use std::ops::Range;

pub(super) struct Inspection<'a, M> {
    pub core: &'a mut M,
    pub ram: Option<&'a [Range<u64>]>,
}
fn denied() -> Error {
    Error::Other("Outside authorized RAM".into())
}
fn permits(range: &Range<u64>, address: u64, bytes: usize) -> bool {
    bytes <= 64 * 1024
        && range.start <= address & !3
        && address
            .checked_add(bytes as u64)
            .and_then(|e| e.checked_add(3))
            .is_some_and(|e| e & !3 <= range.end)
}
macro_rules! reader {
    ($read:ident,$write:ident,$ty:ty) => {
        fn $read(&mut self, addr: u64, out: &mut [$ty]) -> Result<(), Error> {
            if self.ram.is_some_and(|banks| {
                !banks
                    .iter()
                    .any(|r| permits(r, addr, std::mem::size_of_val(out)))
            }) {
                return Err(denied());
            }
            self.core.$read(addr, out)
        }
        fn $write(&mut self, _: u64, _: &[$ty]) -> Result<(), Error> {
            Err(denied())
        }
    };
}
impl<M: MemoryInterface> MemoryInterface for Inspection<'_, M> {
    reader!(read_8, write_8, u8);
    reader!(read_16, write_16, u16);
    reader!(read_32, write_32, u32);
    reader!(read_64, write_64, u64);
    fn supports_native_64bit_access(&mut self) -> bool {
        self.core.supports_native_64bit_access()
    }
    fn supports_8bit_transfers(&self) -> Result<bool, Error> {
        self.core.supports_8bit_transfers()
    }
    fn flush(&mut self) -> Result<(), Error> {
        Ok(())
    }
}
#[test]
fn guards_aligned_reads_and_overflow() {
    let dtcm = 0x2000_0000..0x2002_0000;
    assert!(permits(&dtcm, 0x2001_fffc, 4));
    assert!(!permits(&dtcm, 0x2002_0000, 4));
    assert!(permits(&(4..12), 5, 7));
    assert!(!permits(&(5..12), 5, 1));
    assert!(!permits(&(4..11), 9, 1));
    assert!(!permits(&(0..u64::MAX), u64::MAX, 1));
}
