use std::ffi::c_void;

use windows::Win32::Foundation::{CloseHandle, HANDLE, S_FALSE, S_OK};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{CreateEventW, SetEvent};

use crate::types::MediaError;

pub(crate) struct ComInitGuard {
    should_uninit: bool,
}

impl ComInitGuard {
    pub(crate) fn init_multithreaded() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            should_uninit: hr == S_OK || hr == S_FALSE,
        }
    }
}

impl Drop for ComInitGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

pub(crate) struct OwnedHandle(pub(crate) HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub(crate) struct SafeEventHandle(isize);

impl SafeEventHandle {
    pub(crate) fn new(manual_reset: bool, initial_state: bool) -> Result<Self, MediaError> {
        let handle = unsafe { CreateEventW(None, manual_reset, initial_state, None) }
            .map_err(|e| MediaError::AudioIo(format!("Falha ao criar evento Win32: {e}")))?;
        Ok(Self(handle.0 as isize))
    }

    pub(crate) fn as_handle(&self) -> HANDLE {
        HANDLE(self.0 as *mut c_void)
    }

    pub(crate) fn signal(&self) {
        unsafe {
            let _ = SetEvent(self.as_handle());
        }
    }
}

impl Drop for SafeEventHandle {
    fn drop(&mut self) {
        let handle = self.as_handle();
        if !handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
    }
}
