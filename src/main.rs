#![windows_subsystem = "windows"]

// Native pressedkeyboard scaffold: a plain Win32 topmost window with a
// message loop. This proves the branch, crate, and CI pipeline compile and
//
// Next steps for the prototype, in order:
// 1. Layered transparent click-through overlay (WS_EX_LAYERED |
//    WS_EX_TRANSPARENT) with per-pixel alpha rendering.
// 2. Direct2D + DirectWrite keycap rendering and animation.
// 4. Tray icon and menu via Shell_NotifyIcon / TrackPopupMenu.
//
// Right-click the window to close it.

use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, SetBkMode,
            SetTextColor, TextOutW, TRANSPARENT,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetMessageW,
            GetSystemMetrics, PostQuitMessage, RegisterClassW, ShowWindow, TranslateMessage,
            MSG, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_DESTROY,
            WM_PAINT, WM_RBUTTONUP, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
        },
    },
};

const WINDOW_WIDTH: i32 = 720;
const WINDOW_HEIGHT: i32 = 140;

fn main() {
    unsafe {
        let instance = GetModuleHandleW(None).expect("GetModuleHandleW failed");
        let class_name: PCWSTR = w!("pressedkeyboardNativeWindow");

        let window_class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&window_class);

        let screen_width = GetSystemMetrics(SM_CXSCREEN);
        let screen_height = GetSystemMetrics(SM_CYSCREEN);
        let x = (screen_width - WINDOW_WIDTH) / 2;
        let y = screen_height - WINDOW_HEIGHT - 64;

        let ex_style: WINDOW_EX_STYLE = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let style: WINDOW_STYLE = WS_POPUP | WS_VISIBLE;

        let window = CreateWindowExW(
            ex_style,
            class_name,
            w!("pressedkeyboard"),
            style,
            x,
            y,
            WINDOW_WIDTH,
            WINDOW_HEIGHT,
            None,
            None,
            instance,
            None,
        )
        .expect("CreateWindowExW failed");

        let _ = ShowWindow(window, SW_SHOW);

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).into() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            let mut paint = Default::default();
            let device_context = BeginPaint(window, &mut paint);

            let mut client_rect = RECT::default();
            let _ = GetClientRect(window, &mut client_rect);

            // COLORREF is 0x00BBGGRR.
            let background = CreateSolidBrush(COLORREF(0x0014_1010));
            FillRect(device_context, &client_rect, background);
            let _ = DeleteObject(background.into());

            SetBkMode(device_context, TRANSPARENT);
            SetTextColor(device_context, COLORREF(0x00FA_F7F7));
            let label: Vec<u16> = "pressedkeyboard native scaffold"
                .encode_utf16()
                .collect();
            let _ = TextOutW(device_context, 24, 24, &label);

            let _ = EndPaint(window, &paint);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(window);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}
