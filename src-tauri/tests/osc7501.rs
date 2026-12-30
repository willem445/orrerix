//! Does an OSC 7501 (program status) sequence survive the ConPTY host the app
//! ships? (#3983)
//!
//! omp writes `ESC ]7501;state=…:app=omp ESC \` to its terminal. Orrerix can use
//! that as a status signal only if the bytes reach the pty reader. ConPTY is not
//! a pipe: the console host parses what a child writes and emits its own stream,
//! so a sequence it does not know can be lost. This test measures it on the real
//! path: a real ConPTY, a real child process and the pane's own output ring.
//!
//! **The host under test is the bundled one.** A test executable lives in
//! `target/<profile>/deps`, where `build.rs` puts no `conpty.dll`, so
//! portable-pty would fall back to the inbox conhost. The test loads
//! `resources/conhost/conpty.dll` by full path first; portable-pty's
//! `LoadLibrary("conpty.dll")` then returns that same module, and the module
//! starts the `OpenConsole.exe` beside it. The test asserts which file is
//! loaded, so it cannot silently measure the inbox host.
//!
//! The child is this test executable run again, so no agent CLI and no shell is
//! involved.
#![cfg(windows)]

use std::ffi::c_void;
use std::io::Write;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use loomux_engine::programstatus::ProgramState;
use loomux_lib::pty::PtyManager;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetModuleFileNameW(module: *mut c_void, buf: *mut u16, size: u32) -> u32;
    fn GetStdHandle(which: u32) -> *mut c_void;
    fn GetConsoleMode(handle: *mut c_void, mode: *mut u32) -> i32;
    fn SetConsoleMode(handle: *mut c_void, mode: u32) -> i32;
}

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const ENABLE_PROCESSED_OUTPUT: u32 = 0x1;
const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x4;

const BEGIN: &str = "OSC7501-BEGIN";
const END: &str = "OSC7501-END";
/// A sequence the console host is known to carry: the window title. It shows the
/// host handled OSC from this child at all, so a missing 7501 means something.
const TITLE_CONTROL: &str = "osc7501-title-control";
/// The shapes omp writes, without the terminator, which the host may rewrite.
const STATUS_WORKING: &str = "\x1b]7501;state=working:app=omp";
const STATUS_BLOCKED: &str = "\x1b]7501;state=blocked:kind=permission:app=omp";
const STATUS_IDLE: &str = "\x1b]7501;state=idle:app=omp";

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn bundled_conpty() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("resources").join("conhost").join("conpty.dll")
}

/// Load the bundled `conpty.dll` and prove it is the module `conpty.dll` names.
fn preload_bundled_conpty() {
    let dll = bundled_conpty();
    assert!(dll.is_file(), "the bundled ConPTY is missing: {}", dll.display());
    // SAFETY: plain loader calls on NUL-terminated buffers that outlive them.
    let loaded = unsafe {
        assert!(!LoadLibraryW(wide(dll.as_os_str()).as_ptr()).is_null(), "LoadLibraryW failed");
        let by_name = GetModuleHandleW(wide(std::ffi::OsStr::new("conpty.dll")).as_ptr());
        assert!(!by_name.is_null(), "conpty.dll is not loaded by name");
        let mut buf = [0u16; 1024];
        let n = GetModuleFileNameW(by_name, buf.as_mut_ptr(), buf.len() as u32) as usize;
        assert!(n > 0 && n < buf.len(), "GetModuleFileNameW failed");
        PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]))
    };
    assert_eq!(
        loaded.canonicalize().expect("loaded module path"),
        dll.canonicalize().expect("bundled dll path"),
        "portable-pty would use a different conpty.dll than the one the app ships"
    );
}

/// The child half. Ignored so that a plain test run never executes it; the
/// parent runs it by name on a ConPTY.
#[test]
#[ignore = "the child process of the measurement; the parent test starts it"]
fn osc7501_child() {
    // SAFETY: the standard output handle of this process.
    let vt = unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0u32;
        GetConsoleMode(h, &mut mode) != 0
            && SetConsoleMode(h, mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    };
    let mut out = std::io::stdout();
    write!(
        out,
        "{BEGIN} vt={vt}\r\n\
         \x1b]0;{TITLE_CONTROL}\x07\
         {STATUS_WORKING}\x1b\\\
         working-line\r\n\
         {STATUS_BLOCKED}\x1b\\\
         {STATUS_IDLE}\x07\
         {END}\r\n"
    )
    .expect("write to the console");
    out.flush().expect("flush the console");
    // Let the host drain before the process goes away.
    std::thread::sleep(Duration::from_millis(500));
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle.as_bytes())
}

#[test]
fn osc_7501_reaches_the_pty_reader_through_the_bundled_conpty() {
    preload_bundled_conpty();
    let exe = std::env::current_exe().expect("this test executable");
    let pm = PtyManager::default();
    let id = 39831;
    let (_pid, _held) = pm
        .register_command_for_test(
            id,
            exe.to_str().expect("a UTF-8 target path"),
            &["osc7501_child", "--exact", "--ignored", "--nocapture", "--test-threads=1"],
            true,
        )
        .expect("spawn the child on a ConPTY");

    let deadline = Instant::now() + Duration::from_secs(60);
    let out = loop {
        let out = pm.output_tail(id).expect("the pane is registered");
        if contains(&out, END) {
            break out;
        }
        assert!(
            Instant::now() < deadline,
            "the child's end marker never arrived; got {:?}",
            String::from_utf8_lossy(&out)
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    // The host may emit a sequence just after the text that followed it.
    std::thread::sleep(Duration::from_millis(1000));
    let out = pm.output_tail(id).unwrap_or(out);
    let parsed = pm.program_states().get(&id).copied();
    pm.kill(id);
    let shown = format!("{:?}", String::from_utf8_lossy(&out));
    eprintln!("bytes from the bundled ConPTY: {shown}");

    // Controls first: the child ran with VT processing on, and the host handled
    // an OSC it is known to know.
    assert!(contains(&out, "vt=true"), "the child could not enable VT processing: {shown}");
    assert!(contains(&out, BEGIN), "the start marker is missing: {shown}");
    assert!(contains(&out, TITLE_CONTROL), "the title control is missing: {shown}");
    // The measurement.
    for status in [STATUS_WORKING, STATUS_BLOCKED, STATUS_IDLE] {
        assert!(
            contains(&out, status),
            "the bundled ConPTY dropped or changed {status:?}: {shown}"
        );
    }
    // And the pane's reader parsed them, whatever terminator the host wrote:
    // the last record the child sent is `idle`.
    assert_eq!(parsed, Some(ProgramState::Idle), "{shown}");
}
