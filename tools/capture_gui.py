"""Capture the native GUI window with PrintWindow, optionally clicking its language toggle."""
from __future__ import annotations

import argparse
import ctypes
import time
from ctypes import wintypes
from pathlib import Path

from PIL import Image

user32 = ctypes.windll.user32
gdi32 = ctypes.windll.gdi32
user32.PrintWindow.argtypes = [wintypes.HWND, wintypes.HDC, wintypes.UINT]
user32.PrintWindow.restype = wintypes.BOOL
user32.FindWindowW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR]
user32.FindWindowW.restype = wintypes.HWND
user32.SendMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user32.SendMessageW.restype = ctypes.c_ssize_t
user32.GetDpiForWindow.argtypes = [wintypes.HWND]
user32.GetDpiForWindow.restype = wintypes.UINT


class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [
        ("biSize", wintypes.DWORD),
        ("biWidth", wintypes.LONG),
        ("biHeight", wintypes.LONG),
        ("biPlanes", wintypes.WORD),
        ("biBitCount", wintypes.WORD),
        ("biCompression", wintypes.DWORD),
        ("biSizeImage", wintypes.DWORD),
        ("biXPelsPerMeter", wintypes.LONG),
        ("biYPelsPerMeter", wintypes.LONG),
        ("biClrUsed", wintypes.DWORD),
        ("biClrImportant", wintypes.DWORD),
    ]


class BITMAPINFO(ctypes.Structure):
    _fields_ = [("bmiHeader", BITMAPINFOHEADER), ("bmiColors", wintypes.DWORD * 3)]


def find_window() -> int:
    hwnd = user32.FindWindowW("JianyingExportPatchGuiWindow", None)
    if not hwnd:
        raise SystemExit("GUI window not found")
    return int(hwnd)


def capture(hwnd: int, out: str) -> None:
    rect = wintypes.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(rect))
    w, h = rect.right - rect.left, rect.bottom - rect.top
    hdc = user32.GetDC(0)
    mem = gdi32.CreateCompatibleDC(hdc)
    bmp = gdi32.CreateCompatibleBitmap(hdc, w, h)
    old = gdi32.SelectObject(mem, bmp)
    ok = user32.PrintWindow(hwnd, mem, 2)
    info = BITMAPINFO()
    info.bmiHeader.biSize = ctypes.sizeof(BITMAPINFOHEADER)
    info.bmiHeader.biWidth = w
    info.bmiHeader.biHeight = -h
    info.bmiHeader.biPlanes = 1
    info.bmiHeader.biBitCount = 32
    info.bmiHeader.biCompression = 0
    buf = ctypes.create_string_buffer(w * h * 4)
    gdi32.GetDIBits(mem, bmp, 0, h, buf, ctypes.byref(info), 0)
    image = Image.frombuffer("RGBA", (w, h), buf, "raw", "BGRA", 0, 1).convert("RGB")
    Path(out).parent.mkdir(parents=True, exist_ok=True)
    image.save(out)
    gdi32.SelectObject(mem, old)
    gdi32.DeleteObject(bmp)
    gdi32.DeleteDC(mem)
    user32.ReleaseDC(0, hdc)
    print(f"captured {w}x{h} ok={ok} -> {out}")


def click(hwnd: int, x: int, y: int) -> None:
    lp = (y << 16) | (x & 0xFFFF)
    user32.SendMessageW(hwnd, 0x0201, 1, lp)  # WM_LBUTTONDOWN
    user32.SendMessageW(hwnd, 0x0202, 0, lp)  # WM_LBUTTONUP


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", default="assets/gui-screenshot.png")
    parser.add_argument("--click-lang", action="store_true")
    parser.add_argument("--click-theme", type=int, default=0, help="cycle the theme button this many times")
    parser.add_argument("--click-update", action="store_true", help="click the check-for-updates button")
    parser.add_argument("--wait", type=float, default=0.0, help="seconds to wait before capture")
    args = parser.parse_args()
    hwnd = find_window()
    client = wintypes.RECT()
    user32.GetClientRect(hwnd, ctypes.byref(client))
    dpi = user32.GetDpiForWindow(hwnd) or 96
    scale = dpi / 96.0
    if args.click_lang:
        click(hwnd, client.right - round((36 + 41) * scale), round((25 + 16) * scale))
        time.sleep(0.4)
    for _ in range(args.click_theme):
        click(hwnd, client.right - round(194 * scale), round((25 + 16) * scale))
        time.sleep(0.4)
    if args.click_update:
        click(hwnd, client.right - round(334 * scale), round((25 + 16) * scale))
        time.sleep(0.4)
    if args.wait > 0:
        time.sleep(args.wait)
    capture(hwnd, args.out)


if __name__ == "__main__":
    main()
