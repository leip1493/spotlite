//! Watcher ReadDirectoryChangesW de Spotlite (VS3a — wave 2).

use std::ffi::c_void;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_NOTIFY_ENUM_DIR, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
    FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_CREATION, FILE_NOTIFY_CHANGE_DIR_NAME,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadDirectoryChangesW,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchKind {
    Added,
    Modified,
    Removed,
    RenameOld,
    RenameNew,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchEvent {
    pub path: PathBuf,
    pub kind: WatchKind,
    pub is_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchMessage {
    Event(WatchEvent),
    Overflow,
}

#[derive(Debug)]
pub struct WatchError {
    message: String,
}

impl WatchError {
    fn new(message: String) -> Self {
        Self { message }
    }
}

impl fmt::Display for WatchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for WatchError {}

struct SharedState {
    handle: Option<HANDLE>,
    stop: bool,
}

pub struct Watcher {
    shared: Arc<Mutex<SharedState>>,
    join: Option<JoinHandle<()>>,
}

struct WatchState {
    root: PathBuf,
    recursive: bool,
    handle: HANDLE,
    event: HANDLE,
    buffer: Vec<u8>,
    overlapped: Box<OVERLAPPED>,
}

// SAFETY: `WatchState` is moved to the watcher thread once and only that thread touches
// the OVERLAPPED after spawn issued the first asynchronous read.
unsafe impl Send for WatchState {}

impl Watcher {
    pub fn spawn(
        root: &Path,
        recursive: bool,
    ) -> Result<(Watcher, Receiver<WatchMessage>), WatchError> {
        let handle = open_directory(root)?;
        let event = match create_event() {
            Ok(event) => event,
            Err(error) => {
                close_handle(handle);
                return Err(error);
            }
        };

        // SAFETY: OVERLAPPED is plain-old-data; all-zero is its documented initial state.
        let mut overlapped = Box::new(unsafe { std::mem::zeroed::<OVERLAPPED>() });
        overlapped.hEvent = event;
        let mut state = WatchState {
            root: root.to_path_buf(),
            recursive,
            handle,
            event,
            buffer: vec![0u8; 64 * 1024],
            overlapped,
        };

        // Issue the first read before returning so changes right after spawn are not missed.
        // SAFETY: `state.buffer` and `state.overlapped` stay alive until the thread ends.
        let first = unsafe {
            ReadDirectoryChangesW(
                state.handle,
                state.buffer.as_mut_ptr().cast::<c_void>(),
                state.buffer.len() as u32,
                i32::from(state.recursive),
                notify_filter(),
                std::ptr::null_mut(),
                &mut *state.overlapped,
                None,
            )
        };
        if first == 0 {
            // SAFETY: no pointers involved.
            let code = unsafe { GetLastError() };
            if code != ERROR_IO_PENDING {
                close_handle(event);
                close_handle(handle);
                return Err(WatchError::new(format!(
                    "no se pudo iniciar ReadDirectoryChangesW (error {code})"
                )));
            }
        }

        let (sender, receiver) = mpsc::channel();
        let shared = Arc::new(Mutex::new(SharedState {
            handle: Some(handle),
            stop: false,
        }));
        let thread_shared = Arc::clone(&shared);
        let join = match thread::Builder::new()
            .name("spotlite-watch".to_string())
            .spawn(move || watch_loop(state, thread_shared, sender))
        {
            Ok(join) => join,
            Err(error) => {
                close_handle(event);
                close_handle(handle);
                return Err(WatchError::new(format!(
                    "no se pudo crear el hilo: {error}"
                )));
            }
        };
        Ok((
            Watcher {
                shared,
                join: Some(join),
            },
            receiver,
        ))
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        {
            let mut shared = self
                .shared
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            shared.stop = true;
            if let Some(handle) = shared.handle {
                // SAFETY: cancels the pending read on the watcher's handle without closing it.
                unsafe {
                    CancelIoEx(handle, std::ptr::null());
                }
            }
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn notify_filter() -> u32 {
    FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_ATTRIBUTES
        | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_LAST_WRITE
        | FILE_NOTIFY_CHANGE_CREATION
}

fn open_directory(root: &Path) -> Result<HANDLE, WatchError> {
    use std::os::windows::ffi::OsStrExt;

    let wide: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        // SAFETY: no pointers involved.
        let code = unsafe { GetLastError() };
        return Err(WatchError::new(format!(
            "no se pudo abrir el directorio '{}' (error {code})",
            root.display()
        )));
    }
    Ok(handle)
}

fn create_event() -> Result<HANDLE, WatchError> {
    // SAFETY: null security attributes and unnamed event are valid.
    let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
    if event == 0 {
        // SAFETY: no pointers involved.
        let code = unsafe { GetLastError() };
        return Err(WatchError::new(format!(
            "no se pudo crear el evento de E/S (error {code})"
        )));
    }
    Ok(event)
}

fn close_handle(handle: HANDLE) {
    if handle != 0 && handle != INVALID_HANDLE_VALUE {
        // SAFETY: caller transfers ownership of a valid handle exactly once.
        unsafe {
            CloseHandle(handle);
        }
    }
}

fn watch_loop(
    mut state: WatchState,
    shared: Arc<Mutex<SharedState>>,
    sender: Sender<WatchMessage>,
) {
    let WatchState {
        root,
        recursive,
        handle,
        event: event_handle,
        buffer,
        overlapped,
    } = &mut state;

    'watch: loop {
        let mut bytes_returned: u32 = 0;
        // SAFETY: an asynchronous read is pending on `overlapped`; the wait is valid.
        let result = unsafe { GetOverlappedResult(*handle, &**overlapped, &mut bytes_returned, 1) };
        if result == 0 {
            // SAFETY: no pointers involved.
            let code = unsafe { GetLastError() };
            match classify_read_error(code) {
                ReadErrorAction::Overflow => {
                    if sender.send(WatchMessage::Overflow).is_err() {
                        break 'watch;
                    }
                }
                ReadErrorAction::Stop => break 'watch,
            }
        } else {
            let used = (bytes_returned as usize).min(buffer.len());
            for event in parse_notify_buffer(root, &buffer[..used]) {
                if sender.send(WatchMessage::Event(event)).is_err() {
                    break 'watch;
                }
            }
        }

        // Re-arm under the shared lock so `Drop` cannot slip between the stop check and
        // issuing the next read (which would leave a pending read that nobody cancels).
        {
            let shared_state = shared.lock().unwrap_or_else(|error| error.into_inner());
            if shared_state.stop {
                break 'watch;
            }
            loop {
                // SAFETY: `event_handle` is a valid event owned by this watcher.
                unsafe {
                    ResetEvent(*event_handle);
                }
                let ok = unsafe {
                    ReadDirectoryChangesW(
                        *handle,
                        buffer.as_mut_ptr().cast::<c_void>(),
                        buffer.len() as u32,
                        i32::from(*recursive),
                        notify_filter(),
                        std::ptr::null_mut(),
                        &mut **overlapped,
                        None,
                    )
                };
                if ok != 0 {
                    break;
                }
                // SAFETY: no pointers involved.
                let code = unsafe { GetLastError() };
                if code == ERROR_IO_PENDING {
                    break;
                }
                match classify_read_error(code) {
                    ReadErrorAction::Overflow => {
                        if sender.send(WatchMessage::Overflow).is_err() {
                            break 'watch;
                        }
                    }
                    ReadErrorAction::Stop => break 'watch,
                }
            }
        }
    }

    let owned_handle = {
        let mut shared = shared.lock().unwrap_or_else(|error| error.into_inner());
        shared.handle.take()
    };
    if let Some(handle) = owned_handle {
        close_handle(handle);
    }
    close_handle(*event_handle);
}

pub fn parse_notify_buffer(root: &Path, buffer: &[u8]) -> Vec<WatchEvent> {
    let mut events = Vec::new();
    let mut offset = 0usize;
    while offset + 12 <= buffer.len() {
        let next = u32::from_le_bytes(buffer[offset..offset + 4].try_into().unwrap());
        let action = u32::from_le_bytes(buffer[offset + 4..offset + 8].try_into().unwrap());
        let len = u32::from_le_bytes(buffer[offset + 8..offset + 12].try_into().unwrap()) as usize;
        let Some(kind) = action_to_kind(action) else {
            break;
        };
        let start = offset + 12;
        let Some(end) = start.checked_add(len) else {
            break;
        };
        if end > buffer.len() || !len.is_multiple_of(2) {
            break;
        }
        let name = utf16le_to_string(&buffer[start..end]);
        let path = root.join(name);
        let is_dir = is_directory(&path);
        events.push(WatchEvent { path, kind, is_dir });
        if next == 0 {
            break;
        }
        if next < 12 {
            break;
        }
        offset += next as usize;
    }
    events
}

fn is_directory(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, GetFileAttributesW};

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
    let attributes = unsafe { GetFileAttributesW(wide.as_ptr()) };
    attributes != u32::MAX && (attributes & FILE_ATTRIBUTE_DIRECTORY) != 0
}

fn action_to_kind(action: u32) -> Option<WatchKind> {
    match action {
        1 => Some(WatchKind::Added),
        2 => Some(WatchKind::Removed),
        3 => Some(WatchKind::Modified),
        4 => Some(WatchKind::RenameOld),
        5 => Some(WatchKind::RenameNew),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadErrorAction {
    Overflow,
    Stop,
}

fn classify_read_error(code: u32) -> ReadErrorAction {
    if code == ERROR_NOTIFY_ENUM_DIR {
        ReadErrorAction::Overflow
    } else {
        ReadErrorAction::Stop
    }
}

fn utf16le_to_string(bytes: &[u8]) -> String {
    let (pairs, _) = bytes.as_chunks::<2>();
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "spotlite-watch-unit-{}-{}-{}",
                std::process::id(),
                n,
                tag
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn push_record(out: &mut Vec<u8>, action: u32, name: &str, next_offset: u32) {
        let utf16: Vec<u16> = name.encode_utf16().collect();
        out.extend_from_slice(&next_offset.to_le_bytes());
        out.extend_from_slice(&action.to_le_bytes());
        out.extend_from_slice(&((utf16.len() * 2) as u32).to_le_bytes());
        for unit in utf16 {
            out.extend_from_slice(&unit.to_le_bytes());
        }
    }

    #[test]
    fn parse_empty_buffer_returns_no_events() {
        let root = Path::new(r"C:\root");
        assert!(parse_notify_buffer(root, &[]).is_empty());
    }

    fn finish_record(out: &mut Vec<u8>, action: u32, name: &str, next_offset: u32) -> usize {
        let start = out.len();
        push_record(out, action, name, next_offset);
        out.len() - start
    }

    #[test]
    fn parse_single_added_file() {
        let tmp = TempDir::new("added");
        std::fs::write(tmp.path().join("a.txt"), b"x").unwrap();
        let mut buf = Vec::new();
        push_record(&mut buf, 1, "a.txt", 0);

        let events = parse_notify_buffer(tmp.path(), &buf);

        assert_eq!(
            events,
            vec![WatchEvent {
                path: tmp.path().join("a.txt"),
                kind: WatchKind::Added,
                is_dir: false,
            }]
        );
    }

    #[test]
    fn parse_chained_records_follow_next_entry_offset() {
        let tmp = TempDir::new("chained");
        std::fs::write(tmp.path().join("a.txt"), b"x").unwrap();
        std::fs::create_dir(tmp.path().join("sub")).unwrap();

        let mut first = Vec::new();
        let first_len = finish_record(&mut first, 1, "a.txt", 0);
        first[0..4].copy_from_slice(&(first_len as u32).to_le_bytes());

        let mut buf = first;
        finish_record(&mut buf, 3, "sub", 0);

        let events = parse_notify_buffer(tmp.path(), &buf);

        assert_eq!(
            events,
            vec![
                WatchEvent {
                    path: tmp.path().join("a.txt"),
                    kind: WatchKind::Added,
                    is_dir: false,
                },
                WatchEvent {
                    path: tmp.path().join("sub"),
                    kind: WatchKind::Modified,
                    is_dir: true,
                },
            ]
        );
    }

    #[test]
    fn parse_maps_every_action_kind() {
        let tmp = TempDir::new("actions");
        std::fs::write(tmp.path().join("f.txt"), b"x").unwrap();
        let actions = [
            (1, WatchKind::Added),
            (2, WatchKind::Removed),
            (3, WatchKind::Modified),
            (4, WatchKind::RenameOld),
            (5, WatchKind::RenameNew),
        ];
        let mut buf = Vec::new();
        for (index, (action, _)) in actions.iter().enumerate() {
            let len = finish_record(&mut buf, *action, "f.txt", 0);
            if index + 1 < actions.len() {
                let start = buf.len() - len;
                buf[start..start + 4].copy_from_slice(&(len as u32).to_le_bytes());
            }
        }

        let events = parse_notify_buffer(tmp.path(), &buf);

        let kinds: Vec<WatchKind> = events.iter().map(|event| event.kind).collect();
        let expected: Vec<WatchKind> = actions.iter().map(|(_, kind)| *kind).collect();
        assert_eq!(kinds, expected);
        assert!(
            events
                .iter()
                .all(|event| event.path == tmp.path().join("f.txt"))
        );
    }

    #[test]
    fn parse_unicode_filename_from_utf16le() {
        let tmp = TempDir::new("unicode");
        let name = "café-😀.txt";
        std::fs::write(tmp.path().join(name), b"x").unwrap();
        let mut buf = Vec::new();
        push_record(&mut buf, 1, name, 0);

        let events = parse_notify_buffer(tmp.path(), &buf);

        assert_eq!(
            events,
            vec![WatchEvent {
                path: tmp.path().join(name),
                kind: WatchKind::Added,
                is_dir: false,
            }]
        );
    }

    #[test]
    fn parse_ignores_truncated_record() {
        let tmp = TempDir::new("truncated");
        std::fs::write(tmp.path().join("ok.txt"), b"x").unwrap();
        let mut first = Vec::new();
        let first_len = finish_record(&mut first, 1, "ok.txt", 0);
        first[0..4].copy_from_slice(&(first_len as u32).to_le_bytes());

        let mut buf = first;
        push_record(&mut buf, 1, "missing.txt", 0);
        buf.truncate(buf.len() - 3);

        let events = parse_notify_buffer(tmp.path(), &buf);

        assert_eq!(events.len(), 1);
        assert_eq!(events[0].path, tmp.path().join("ok.txt"));
    }

    #[test]
    fn classify_overflow_error_emits_overflow() {
        assert_eq!(classify_read_error(1022), ReadErrorAction::Overflow);
    }

    #[test]
    fn classify_abort_and_closed_handle_stop() {
        assert_eq!(classify_read_error(995), ReadErrorAction::Stop);
        assert_eq!(classify_read_error(6), ReadErrorAction::Stop);
        assert_eq!(classify_read_error(5), ReadErrorAction::Stop);
    }
}
