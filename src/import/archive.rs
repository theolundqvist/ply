use super::Result;
use libc::{c_char, c_int, c_void};
use std::{
    ffi::{CStr, CString, OsStr},
    io::{self, Read},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr,
};

// The archive API is optional: plain JSONL and ACP imports don't need libarchive.
type Handle = *mut c_void;
type Action = unsafe extern "C" fn(Handle) -> c_int;
type NewReader = unsafe extern "C" fn() -> Handle;
type OpenReader = unsafe extern "C" fn(Handle, *const c_char, usize) -> c_int;
type NextHeader = unsafe extern "C" fn(Handle, *mut Handle) -> c_int;
type GetString = unsafe extern "C" fn(Handle) -> *const c_char;
type GetType = unsafe extern "C" fn(Handle) -> libc::mode_t;
type ReadData = unsafe extern "C" fn(Handle, *mut c_void, usize) -> isize;
struct Library(Handle);
impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            libc::dlclose(self.0);
        }
    }
}

pub(super) struct Api {
    _library: Library,
    new: NewReader,
    filters: Action,
    tar: Action,
    raw: Action,
    free: Action,
    open: OpenReader,
    next: NextHeader,
    path: GetString,
    filetype: GetType,
    read: ReadData,
    error: GetString,
}
impl Api {
    pub(super) fn load() -> Result<Self> {
        let handle = [
            c"libarchive.so.13",
            c"libarchive.so",
            c"/usr/lib/libarchive.dylib",
        ]
        .into_iter()
        .map(|name| unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_LOCAL | libc::RTLD_NOW) })
        .find(|h| !h.is_null())
        .ok_or("libarchive unavailable")?;
        let library = Library(handle);
        macro_rules! symbol {
            ($name:literal, $signature:ty) => {{
                let ptr = unsafe { libc::dlsym(handle, $name.as_ptr()) };
                if ptr.is_null() {
                    return Err(format!("libarchive missing {:?}", $name).into());
                }
                // Signatures above match archive.h and archive_entry.h. The library
                // remains loaded for the entire lifetime of all reader handles.
                unsafe { std::mem::transmute::<*mut c_void, $signature>(ptr) }
            }};
        }
        Ok(Self {
            _library: library,
            new: symbol!(c"archive_read_new", NewReader),
            filters: symbol!(c"archive_read_support_filter_all", Action),
            tar: symbol!(c"archive_read_support_format_tar", Action),
            raw: symbol!(c"archive_read_support_format_raw", Action),
            free: symbol!(c"archive_read_free", Action),
            open: symbol!(c"archive_read_open_filename", OpenReader),
            next: symbol!(c"archive_read_next_header", NextHeader),
            path: symbol!(c"archive_entry_pathname", GetString),
            filetype: symbol!(c"archive_entry_filetype", GetType),
            read: symbol!(c"archive_read_data", ReadData),
            error: symbol!(c"archive_error_string", GetString),
        })
    }
    pub(super) fn open(&self, path: &Path, raw: bool) -> Result<Reader<'_>> {
        let name = CString::new(path.as_os_str().as_bytes())?;
        let h = unsafe { (self.new)() };
        if h.is_null() {
            return Err("cannot allocate archive reader".into());
        }
        let reader = Reader { api: self, h };
        unsafe {
            (self.filters)(h);
            let format = if raw { self.raw } else { self.tar };
            if format(h) != 0 || (self.open)(h, name.as_ptr(), 128 * 1024) != 0 {
                return Err(reader.error().into());
            }
        }
        Ok(reader)
    }
}
pub(super) struct Reader<'a> {
    api: &'a Api,
    h: Handle,
}
impl Reader<'_> {
    fn error(&self) -> io::Error {
        unsafe {
            let msg = (self.api.error)(self.h);
            if msg.is_null() {
                return io::Error::other("archive read failed");
            }
            io::Error::other(CStr::from_ptr(msg).to_string_lossy().into_owned())
        }
    }
    pub(super) fn next(&mut self) -> Result<Option<PathBuf>> {
        loop {
            let mut entry = ptr::null_mut();
            unsafe {
                match (self.api.next)(self.h, &mut entry) {
                    1 => return Ok(None),
                    0 => {}
                    _ => return Err(self.error().into()),
                }
                if (self.api.filetype)(entry) != libc::S_IFREG {
                    continue;
                }
                let name = (self.api.path)(entry);
                if name.is_null() {
                    return Err("missing archive member name".into());
                }
                return Ok(Some(PathBuf::from(OsStr::from_bytes(
                    CStr::from_ptr(name).to_bytes(),
                ))));
            }
        }
    }
}
impl Read for Reader<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = unsafe { (self.api.read)(self.h, b.as_mut_ptr().cast(), b.len()) };
        if n < 0 {
            Err(self.error())
        } else {
            Ok(n as usize)
        }
    }
}
impl Drop for Reader<'_> {
    fn drop(&mut self) {
        unsafe {
            (self.api.free)(self.h);
        }
    }
}
