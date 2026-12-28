//! The Windows side of [`crate::private_file`]: access lists that let only
//! the user, Windows itself (SYSTEM) and administrators use a file. The last
//! two are what root is on Unix: they can reach every file anyway.
//!
//! Everything works on an open handle, never on a path, so the file checked
//! is the file used. Whatever cannot be read or understood counts as open to
//! others.

use std::ffi::c_void;
use std::fs::{self, File};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    EqualSid, GetAce, GetSecurityDescriptorDacl, GetTokenInformation, IsWellKnownSid, TokenUser,
    WinBuiltinAdministratorsSid, WinLocalSystemSid, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

// Values of the Windows headers, named here so that no further feature of
// windows-sys is needed.
const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const FILE_READ_ATTRIBUTES: u32 = 0x0080;
/// Without it Windows does not open folders.
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
/// Entries that only take rights away: plain, object, callback and
/// callback-object.
const DENY_ACE_TYPES: [u8; 4] = [1, 6, 10, 12];

/// Memory that Windows hands out and wants back through `LocalFree`.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a call documented to be freed this
        // way, and is freed once.
        unsafe { LocalFree(self.0) };
    }
}

/// The user this process runs as.
struct User {
    /// A `TOKEN_USER` and the SID it points to; `u64` for its alignment.
    buffer: Vec<u64>,
}

impl User {
    fn current() -> io::Result<Self> {
        struct Token(HANDLE);
        impl Drop for Token {
            fn drop(&mut self) {
                // SAFETY: opened below and closed once.
                unsafe { CloseHandle(self.0) };
            }
        }

        let mut token: HANDLE = null_mut();
        // SAFETY: the process handle is a constant that needs no closing.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = Token(token);

        // TOKEN_USER plus the longest SID (68 bytes) fits well within this.
        let mut buffer = vec![0u64; 32];
        let size = u32::try_from(std::mem::size_of_val(buffer.as_slice())).unwrap_or(0);
        let mut used = 0;
        // SAFETY: the buffer is writable for `size` bytes.
        let ok = unsafe {
            GetTokenInformation(token.0, TokenUser, buffer.as_mut_ptr().cast(), size, &mut used)
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { buffer })
    }

    /// Valid as long as `self`: it points into the buffer.
    fn sid(&self) -> PSID {
        // SAFETY: `current` filled the buffer with a TOKEN_USER.
        unsafe { (*self.buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    /// The SID in its `S-1-5-...` form.
    fn sid_text(&self) -> io::Result<String> {
        let mut text = null_mut();
        // SAFETY: a valid SID in, a NUL-terminated string out.
        if unsafe { ConvertSidToStringSidW(self.sid(), &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _free = Local(text.cast());
        // SAFETY: the string is NUL-terminated and lives until `_free` drops.
        let wide = unsafe {
            let length = (0..).take_while(|&i| *text.add(i) != 0).count();
            std::slice::from_raw_parts(text, length)
        };
        Ok(String::from_utf16_lossy(wide))
    }

    /// Whether `sid` is this user, SYSTEM or the administrators.
    ///
    /// # Safety
    /// `sid` must point to a valid SID.
    unsafe fn trusts(&self, sid: PSID) -> bool {
        EqualSid(sid, self.sid()) != 0
            || IsWellKnownSid(sid, WinLocalSystemSid) != 0
            || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
    }
}

/// Create `path`, which must not exist, for writing by this user only. The
/// file is born with its access list: set afterwards, another user could get
/// hold of it in between, in a folder where they may change permissions.
pub(crate) fn create_new_private(path: &Path) -> io::Result<File> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    wide.push(0);
    let list = PrivateList::new(false)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: list.descriptor.0,
        bInheritHandle: 0,
    };
    // SAFETY: the path is NUL-terminated, and it and the descriptor outlive
    // the call.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_WRITE | READ_CONTROL,
            0,
            &attributes,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a new handle that nothing else owns.
    let file = unsafe { File::from_raw_handle(handle) };
    require_private(&file)?;
    Ok(file)
}

/// Whether anyone but the user, SYSTEM and administrators can use the file.
pub(crate) fn others_can_use(path: &Path) -> io::Result<bool> {
    let file = fs::OpenOptions::new()
        .access_mode(READ_CONTROL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    Ok(users_of(&file)? != Users::Trusted)
}

/// Replace the access list of the file or folder at `path`.
pub(crate) fn make_private(path: &Path) -> io::Result<()> {
    let file = fs::OpenOptions::new()
        .access_mode(READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    // Refused before anything is changed.
    if users_of(&file)? == Users::ForeignOwner {
        return Err(foreign_owner());
    }
    restrict(&file, file.metadata()?.is_dir())
}

/// The private access list, in the memory Windows built it in.
struct PrivateList {
    descriptor: Local,
}

impl PrivateList {
    fn new(is_dir: bool) -> io::Result<Self> {
        // P: nothing is inherited from the folder above. OICI: what is
        // created in a folder gets the same list. FA: full access. SY and BA
        // are SYSTEM and the administrators.
        let user = User::current()?.sid_text()?;
        let inherit = if is_dir { "OICI" } else { "" };
        let text = format!("D:P(A;{inherit};FA;;;SY)(A;{inherit};FA;;;BA)(A;{inherit};FA;;;{user})");
        let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let mut descriptor = null_mut();
        // SAFETY: a NUL-terminated string in, an allocated descriptor out.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { descriptor: Local(descriptor) })
    }

    /// The list itself, never null; valid as long as `self`.
    fn dacl(&self) -> io::Result<*mut ACL> {
        let (mut present, mut defaulted) = (0, 0);
        let mut dacl: *mut ACL = null_mut();
        // SAFETY: the descriptor is valid as long as `self`.
        let ok = unsafe {
            GetSecurityDescriptorDacl(self.descriptor.0, &mut present, &mut dacl, &mut defaulted)
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        // A missing list would open the file to everyone.
        if present == 0 || dacl.is_null() {
            return Err(io::Error::other("Windows built no access list"));
        }
        Ok(dacl)
    }
}

/// Give the open file or folder the private access list.
fn restrict(file: &File, is_dir: bool) -> io::Result<()> {
    let list = PrivateList::new(is_dir)?;
    // SAFETY: an open handle with WRITE_DAC and a valid list.
    let code = unsafe {
        SetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            list.dacl()?,
            null(),
        )
    };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    require_private(file)
}

/// Read the access list back: a drive without them (exFAT, some network
/// drives) may take one silently.
fn require_private(file: &File) -> io::Result<()> {
    match users_of(file)? {
        Users::Trusted => Ok(()),
        Users::ForeignOwner => Err(foreign_owner()),
        Users::Others => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this drive cannot keep a file private",
        )),
    }
}

fn foreign_owner() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "it belongs to another account, which can always open it",
    )
}

/// Who can use a file.
#[derive(PartialEq, Eq)]
enum Users {
    /// Only the user, SYSTEM and administrators.
    Trusted,
    /// Its owner is someone else, who can always change the list.
    ForeignOwner,
    Others,
}

fn users_of(file: &File) -> io::Result<Users> {
    let user = User::current()?;
    let mut owner: PSID = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let mut descriptor = null_mut();
    // SAFETY: an open handle with READ_CONTROL; `owner` and `dacl` point into
    // the descriptor, which lives until `_free` drops.
    let code = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    let _free = Local(descriptor);

    // No list at all means everyone.
    if owner.is_null() || dacl.is_null() {
        return Ok(Users::Others);
    }
    // SAFETY: a non-null owner is a valid SID inside the descriptor.
    if !unsafe { user.trusts(owner) } {
        return Ok(Users::ForeignOwner);
    }

    // SAFETY: `dacl` is a valid list inside the descriptor.
    for index in 0..u32::from(unsafe { (*dacl).AceCount }) {
        let mut entry = null_mut();
        // SAFETY: the index is below the count.
        if unsafe { GetAce(dacl, index, &mut entry) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: every entry starts with this header.
        let header = unsafe { *entry.cast::<ACE_HEADER>() };
        // An entry of a folder that only counts for the files in it is not
        // skipped: others could use those files.
        if DENY_ACE_TYPES.contains(&header.AceType) {
            continue;
        }
        // The rarer kinds of allowing entry are not read: they count as
        // open to others.
        if header.AceType != ACCESS_ALLOWED_ACE_TYPE {
            return Ok(Users::Others);
        }
        // SAFETY: in an entry of this type the SID starts at `SidStart`.
        let trusted = unsafe {
            let sid = std::ptr::addr_of_mut!((*entry.cast::<ACCESS_ALLOWED_ACE>()).SidStart);
            user.trusts(sid.cast())
        };
        if !trusted {
            return Ok(Users::Others);
        }
    }
    Ok(Users::Trusted)
}
