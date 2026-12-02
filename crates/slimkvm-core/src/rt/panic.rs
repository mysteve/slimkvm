use core::panic::PanicInfo;
use windows_sys::Win32::System::Threading::ExitProcess;

#[panic_handler]
fn panic_handler(info: &PanicInfo) -> ! {
    // Write panic location into ring log & flush before terminating.
    // Hooks and layered windows are automatically cleaned up by Windows on process exit.
    slimkvm::util::log::log_panic(info);
    unsafe { ExitProcess(1) }
}
