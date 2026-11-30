//! The current user's registry on Windows (`HKEY_CURRENT_USER`): what opening at login
//! reads and writes, and what uninstalling takes away.

use std::io;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_ROUTINE_FLAGS, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
    RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::HSTRING;

/// The value `name` of `key` as `flags` reads it, `None` if there is none.
fn read(key: &str, name: &str, flags: REG_ROUTINE_FLAGS) -> io::Result<Option<Vec<u8>>> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let get = |data: Option<&mut [u8]>, size: &mut u32| {
        let data = data.map(|data| data.as_mut_ptr().cast());
        // SAFETY: valid strings, and `data` of `size` bytes if any.
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &key,
                &name,
                flags,
                None,
                data,
                Some(size),
            )
        }
    };
    let mut size = 0;
    match get(None, &mut size) {
        ERROR_FILE_NOT_FOUND => return Ok(None),
        error => win32(error)?,
    }
    let mut data = vec![0; size as usize];
    win32(get(Some(&mut data), &mut size))?;
    data.truncate(size as usize);
    Ok(Some(data))
}

pub fn read_string(key: &str, name: &str) -> io::Result<Option<String>> {
    let Some(bytes) = read(key, name, RRF_RT_REG_SZ)? else {
        return Ok(None);
    };
    let (units, _) = bytes.as_chunks::<2>();
    let units: Vec<u16> = units.iter().map(|&unit| u16::from_le_bytes(unit)).collect();
    let text = units.split(|&unit| unit == 0).next().unwrap_or_default();
    Ok(Some(String::from_utf16_lossy(text)))
}

pub fn read_binary(key: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
    read(key, name, RRF_RT_REG_BINARY)
}

/// Sets the string `name` of `key`, making the key if it is missing.
pub fn write_string(key: &str, name: &str, value: &str) -> io::Result<()> {
    let data: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    // SAFETY: valid strings, and `data` with its length in bytes.
    let error = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            (data.len() * 2) as u32,
        )
    };
    win32(error)
}

/// Deletes the value `name` of `key`: done if there is none.
pub fn delete_value(key: &str, name: &str) -> io::Result<()> {
    // SAFETY: valid strings.
    let error =
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name)) };
    match error {
        ERROR_FILE_NOT_FOUND => Ok(()),
        error => win32(error),
    }
}

/// Deletes `key`, with its values and the keys under it: done if there is none.
pub fn delete_tree(key: &str) -> io::Result<()> {
    // SAFETY: a valid string.
    match unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        error => win32(error),
    }
}

/// The error as `std::io` has it, its kind from the Win32 code (`NotFound`...).
fn win32(error: WIN32_ERROR) -> io::Result<()> {
    if error.is_ok() {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(error.0 as i32))
    }
}

/// Keys of a test's own, deleted after it.
#[cfg(test)]
pub(crate) mod testing {
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_BINARY, RegDeleteTreeW, RegSetKeyValueW,
    };
    use windows::core::HSTRING;

    /// `Software\catmail-tests\<test>-<process>`, and the keys under it.
    pub struct TestKey(pub String);

    impl TestKey {
        pub fn new(test: &str) -> Self {
            Self(format!(
                r"Software\catmail-tests\{test}-{}",
                std::process::id()
            ))
        }

        pub fn under(&self, path: &str) -> String {
            format!(r"{}\{path}", self.0)
        }

        pub fn write_binary(&self, path: &str, name: &str, data: &[u8]) {
            // SAFETY: valid strings and data of its length.
            let error = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    &HSTRING::from(self.under(path)),
                    &HSTRING::from(name),
                    REG_BINARY.0,
                    Some(data.as_ptr().cast()),
                    data.len() as u32,
                )
            };
            super::win32(error).unwrap();
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            // SAFETY: a valid string; the test's own key.
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&self.0)) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::TestKey;
    use super::*;

    #[test]
    fn values_are_read_as_written_and_missing_ones_as_none() {
        let test = TestKey::new("registry");
        let key = test.under("values");
        assert_eq!(read_string(&key, "name").unwrap(), None);
        write_string(&key, "name", "通知 & more").unwrap();
        assert_eq!(
            read_string(&key, "name").unwrap().as_deref(),
            Some("通知 & more")
        );
        test.write_binary("values", "mark", &[3, 0]);
        assert_eq!(read_binary(&key, "mark").unwrap(), Some(vec![3, 0]));
        delete_value(&key, "name").unwrap();
        delete_value(&key, "name").unwrap();
        assert_eq!(read_string(&key, "name").unwrap(), None);
    }

    #[test]
    fn a_tree_goes_with_the_keys_under_it() {
        let test = TestKey::new("registry-tree");
        let (tree, under) = (test.under("tree"), test.under(r"tree\under"));
        write_string(&tree, "name", "value").unwrap();
        write_string(&under, "name", "value").unwrap();
        delete_tree(&tree).unwrap();
        assert_eq!(read_string(&tree, "name").unwrap(), None);
        assert_eq!(read_string(&under, "name").unwrap(), None);
        delete_tree(&tree).unwrap();
    }
}
