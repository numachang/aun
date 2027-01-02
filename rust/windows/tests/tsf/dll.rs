use std::ptr;

use aun_windows::{DllCanUnloadNow, DllGetClassObject, TEXT_SERVICE};
use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, S_FALSE};
use windows::Win32::System::Com::IClassFactory;
use windows::Win32::UI::TextServices::*;
use windows_core::{GUID, HRESULT, IUnknown, Interface};

fn factory(class: &GUID) -> Result<IClassFactory, HRESULT> {
    let mut object = ptr::null_mut();
    unsafe {
        DllGetClassObject(class, &IClassFactory::IID, &mut object)
            .ok()
            .map_err(|error| error.code())?;
        Ok(IClassFactory::from_raw(object))
    }
}

#[test]
fn the_dll_creates_a_text_service_and_stays_loaded() {
    let service: ITfTextInputProcessor = unsafe {
        (factory(&TEXT_SERVICE).unwrap())
            .CreateInstance(None::<&IUnknown>)
            .unwrap()
    };
    assert!(service.cast::<ITfTextInputProcessorEx>().is_ok());
    assert!(service.cast::<ITfDisplayAttributeProvider>().is_ok());
    assert_eq!(DllCanUnloadNow(), S_FALSE);
}

#[test]
fn the_dll_refuses_what_it_does_not_have() {
    assert_eq!(factory(&GUID::zeroed()), Err(CLASS_E_CLASSNOTAVAILABLE));
    let factory = factory(&TEXT_SERVICE).unwrap();
    let outer: IUnknown = factory.cast().unwrap();
    let aggregated = unsafe { factory.CreateInstance::<_, IUnknown>(&outer) };
    assert_eq!(aggregated.unwrap_err().code(), CLASS_E_NOAGGREGATION);
}
