use once_cell::sync::Lazy;

use crate::{alloc, arch, error::Result, pic};
use std::sync::Mutex;

/// Shared allocator for all detours.
pub static POOL: Lazy<Mutex<alloc::ThreadAllocator>> = Lazy::new(|| {
  // TRACKSIDE PATCH: seek within +/- 1 GiB, not the full +/- 2 GiB DETOUR_RANGE.
  // An existing pool anywhere in range gets reused, so with 2 GiB a trampoline could sit
  // ~2 GiB from its target; relocating a RIP-relative prologue operand that points further the
  // same way then overflowed and tripped the is_within_range assert (panic = abort -> the game
  // died at boot on fps::install, 2026-11-05). Halving the radius leaves 1 GiB of headroom for
  // any in-module reference, so every relocation fits.
  let _ = arch::meta::DETOUR_RANGE;
  Mutex::new(alloc::ThreadAllocator::new(0x4000_0000))
});

/// Allocates PIC code at the specified address.
pub fn allocate_pic(
  pool: &mut alloc::ThreadAllocator,
  emitter: &pic::CodeEmitter,
  origin: *const (),
) -> Result<alloc::ExecutableMemory> {
  // Allocate memory close to the origin
  pool.allocate(origin, emitter.len()).map(|mut memory| {
    // Generate code for the obtained address
    let code = emitter.emit(memory.as_ptr() as *const _);
    memory.copy_from_slice(code.as_slice());
    memory
  })
}
