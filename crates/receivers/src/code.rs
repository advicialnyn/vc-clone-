//! The receiver's code on disk: `<data>/receiver.json`, one for the app and `mimvox-server receive`.

use std::fs;
use std::io::{self, Write};

use mimvox_engine_client::path::FullPath;
use serde::{Deserialize, Serialize};

pub use crate::address::Code;

#[derive(Serialize, Deserialize)]
struct Kept {
    code: String,
}

fn file(data_dir: &FullPath) -> FullPath {
    data_dir.join("receiver.json")
}

/// The code made once; a file that holds none is replaced.
pub fn load_or_create(data_dir: &FullPath) -> io::Result<Code> {
    match file(data_dir).read() {
        Ok(text) => {
            let kept = serde_json::from_slice::<Kept>(&text).ok().and_then(|k| Code::parse(&k.code).ok());
            kept.map_or_else(|| rotate(data_dir), Ok)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => rotate(data_dir),
        Err(e) => Err(e),
    }
}

/// A new code in place of the old one. The receiver that runs has to be given it.
pub fn rotate(data_dir: &FullPath) -> io::Result<Code> {
    let code = Code::random();
    let text = serde_json::to_vec(&Kept { code: code.grouped() })?;
    let path = file(data_dir);
    data_dir.create_dir_all()?;
    let part = path.with_file_name("receiver.json.part")?;
    let written = (|| {
        if let Err(e) = part.remove_file()
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e);
        }
        let mut file = part.open_with(&private())?;
        #[cfg(windows)]
        owner_only(&part)?;
        file.write_all(&text)?;
        file.sync_all()?;
        drop(file);
        part.rename(&path)
    })();
    if written.is_err() {
        let _ = part.remove_file();
    }
    written.map(|()| code)
}

fn private() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

/// A data folder outside the user's profile gives its files to every user of the computer.
#[cfg(windows)]
fn owner_only(path: &FullPath) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        EXPLICIT_ACCESS_W, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, SET_ACCESS, SetEntriesInAclW, SetNamedSecurityInfoW,
        TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
    };
    use windows_sys::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetTokenInformation, NO_INHERITANCE, PROTECTED_DACL_SECURITY_INFORMATION,
        TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
    let done = |code: u32| {
        if code == ERROR_SUCCESS { Ok(()) } else { Err(io::Error::from_raw_os_error(code as i32)) }
    };
    let wide: Vec<u16> = path.as_path().as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the token's user lives in `user` (aligned as TOKEN_USER needs) until the end; the list the system
    // allocates is freed once; `wide` ends with a NUL.
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut user = [0u64; 32];
        let mut length = 0;
        let read =
            GetTokenInformation(token, TokenUser, user.as_mut_ptr().cast(), size_of_val(&user) as u32, &mut length);
        let error = io::Error::last_os_error();
        CloseHandle(token);
        if read == 0 {
            return Err(error);
        }
        let access = EXPLICIT_ACCESS_W {
            grfAccessPermissions: FILE_ALL_ACCESS,
            grfAccessMode: SET_ACCESS,
            grfInheritance: NO_INHERITANCE,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: ptr::null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_USER,
                ptstrName: (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid.cast(),
            },
        };
        let mut list: *mut ACL = ptr::null_mut();
        done(SetEntriesInAclW(1, &access, ptr::null(), &mut list))?;
        let set = SetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            list,
            ptr::null(),
        );
        LocalFree(list.cast());
        done(set)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_stays_until_a_new_one_is_made() {
        let dir = tempfile::tempdir().unwrap();
        let data = FullPath::full(dir.path().join("data")).unwrap();
        let first = load_or_create(&data).unwrap().grouped();
        assert_eq!(load_or_create(&data).unwrap().grouped(), first);
        let second = rotate(&data).unwrap().grouped();
        assert_ne!(second, first);
        assert_eq!(load_or_create(&data).unwrap().grouped(), second);
        assert_eq!(fs::read_dir(data.as_path()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(file(&data).metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn a_broken_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let data = FullPath::full(dir.path()).unwrap();
        for text in ["", "{}", "{\"code\":\"ABC\"}"] {
            file(&data).write(text).unwrap();
            let code = load_or_create(&data).unwrap().grouped();
            assert_eq!(load_or_create(&data).unwrap().grouped(), code);
        }
    }
}
