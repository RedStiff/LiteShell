fn main() {
    type N = windows::Win32::UI::Shell::NOTIFYICONDATAW;
    println!("NOTIFYICONDATAW size={}", std::mem::size_of::<N>());
    println!("hWnd={}", std::mem::offset_of!(N, hWnd));
    println!("uID={}", std::mem::offset_of!(N, uID));
    println!("uFlags={}", std::mem::offset_of!(N, uFlags));
    println!("uCallbackMessage={}", std::mem::offset_of!(N, uCallbackMessage));
    println!("hIcon={}", std::mem::offset_of!(N, hIcon));
    println!("szTip={}", std::mem::offset_of!(N, szTip));
    println!("guidItem={}", std::mem::offset_of!(N, guidItem));
    #[repr(C)]
    struct CopyData {
        dw_data: usize,
        cb_data: u32,
        lp_data: *mut core::ffi::c_void,
    }
    println!("our CopyData size={}", std::mem::size_of::<CopyData>());
    println!("our cb_data={}", std::mem::offset_of!(CopyData, cb_data));
    println!("our lp_data={}", std::mem::offset_of!(CopyData, lp_data));
}
