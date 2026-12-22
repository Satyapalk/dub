"""Capture every ai-dub desktop page and combine them into a single PDF."""
import ctypes
import os
import subprocess
import sys
import time
from PIL import Image, ImageDraw

try:
    import ctypes.wintypes as wt
except Exception:  # pragma: no cover
    class _WT:
        DWORD = ctypes.c_uint32

    wt = _WT()

ROOT = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
EXE = os.path.join(ROOT, "target", "release", "ai-dub-desktop.exe")
SHOT_DIR = os.path.join(ROOT, "docs", "screenshots")
PDF_PATH = os.path.join(SHOT_DIR, "ai-dub-all-pages.pdf")

PAGES = [
    ("Browse", "dashboard"),
    ("Series", "series"),
    ("Run", "run"),
    ("Setup", "setup"),
    ("Settings", "settings"),
    ("Watch", "watch"),
]

user32 = ctypes.windll.user32
gdi32 = ctypes.windll.gdi32
user32.FindWindowW.restype = ctypes.c_void_p
user32.FindWindowW.argtypes = [ctypes.c_wchar_p, ctypes.c_wchar_p]
user32.GetDC.restype = ctypes.c_void_p
user32.GetDC.argtypes = [ctypes.c_void_p]
gdi32.CreateCompatibleDC.restype = ctypes.c_void_p
gdi32.CreateCompatibleDC.argtypes = [ctypes.c_void_p]
gdi32.CreateCompatibleBitmap.restype = ctypes.c_void_p
gdi32.CreateCompatibleBitmap.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int]
gdi32.SelectObject.restype = ctypes.c_void_p
gdi32.SelectObject.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
gdi32.DeleteObject.restype = ctypes.c_int
gdi32.DeleteObject.argtypes = [ctypes.c_void_p]
gdi32.DeleteDC.restype = ctypes.c_int
gdi32.DeleteDC.argtypes = [ctypes.c_void_p]
gdi32.GetDIBits.restype = ctypes.c_int
gdi32.GetDIBits.argtypes = [
    ctypes.c_void_p,
    ctypes.c_void_p,
    ctypes.c_uint32,
    ctypes.c_uint32,
    ctypes.c_void_p,
    ctypes.c_void_p,
    ctypes.c_uint32,
]
user32.PrintWindow.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint32]
user32.ShowWindow.argtypes = [ctypes.c_void_p, ctypes.c_int]
user32.SetForegroundWindow.argtypes = [ctypes.c_void_p]
user32.ReleaseDC.argtypes = [ctypes.c_void_p, ctypes.c_void_p]

PW_RENDERFULLCONTENT = 2
SW_RESTORE = 9


class RECT(ctypes.Structure):
    _fields_ = [
        ("left", ctypes.c_long),
        ("top", ctypes.c_long),
        ("right", ctypes.c_long),
        ("bottom", ctypes.c_long),
    ]


user32.GetWindowRect.argtypes = [ctypes.c_void_p, ctypes.POINTER(RECT)]
user32.GetWindowThreadProcessId.argtypes = [ctypes.c_void_p, ctypes.POINTER(wt.DWORD)]
user32.GetWindowThreadProcessId.restype = ctypes.c_uint32
user32.IsWindowVisible.argtypes = [ctypes.c_void_p]
user32.GetWindowTextLengthW.argtypes = [ctypes.c_void_p]
user32.GetWindowTextW.argtypes = [ctypes.c_void_p, ctypes.c_wchar_p, ctypes.c_int]
user32.EnumWindows.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
user32.PrintWindow.restype = ctypes.c_int


def find_window(pid=None):
    """Find the app window. When pid is given, prefer a window owned by that process."""
    results = []
    by_pid = []

    @ctypes.WINFUNCTYPE(ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p)
    def cb(hwnd, _):
        if user32.IsWindowVisible(hwnd):
            if pid is None:
                length = user32.GetWindowTextLengthW(hwnd)
                buf = ctypes.create_unicode_buffer(length + 1)
                user32.GetWindowTextW(hwnd, buf, length + 1)
                if "ai-dub" in buf.value.lower():
                    results.append(hwnd)
            else:
                wpid = wt.DWORD()
                user32.GetWindowThreadProcessId(hwnd, ctypes.byref(wpid))
                if wpid.value == pid:
                    by_pid.append(hwnd)
        return True

    user32.EnumWindows(cb, None)
    if by_pid:
        return by_pid[0]
    if results:
        return results[0]
    return None


def grab_print_window(hwnd) -> Image.Image:
    rect = RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(rect))
    w, h = rect.right - rect.left, rect.bottom - rect.top
    hdc = user32.GetDC(hwnd)
    mem = gdi32.CreateCompatibleDC(hdc)
    bmp = gdi32.CreateCompatibleBitmap(hdc, w, h)
    old = gdi32.SelectObject(mem, bmp)
    ok = user32.PrintWindow(hwnd, mem, PW_RENDERFULLCONTENT)
    # Read back as 24-bit BGR (GDI pads each row to a multiple of 4 bytes)
    class BITMAPINFOHEADER(ctypes.Structure):
        _fields_ = [
            ("biSize", ctypes.c_uint32),
            ("biWidth", ctypes.c_long),
            ("biHeight", ctypes.c_long),
            ("biPlanes", ctypes.c_uint16),
            ("biBitCount", ctypes.c_uint16),
            ("biCompression", ctypes.c_uint32),
            ("biSizeImage", ctypes.c_uint32),
            ("biXPelsPerMeter", ctypes.c_long),
            ("biYPelsPerMeter", ctypes.c_long),
            ("biClrUsed", ctypes.c_uint32),
            ("biClrImportant", ctypes.c_uint32),
        ]

    stride = ((w * 3 + 3) // 4) * 4
    bih = BITMAPINFOHEADER()
    bih.biSize = ctypes.sizeof(bih)
    bih.biWidth = w
    bih.biHeight = -h  # top-down
    bih.biPlanes = 1
    bih.biBitCount = 24
    bih.biCompression = 0
    buf = ctypes.create_string_buffer(stride * h)
    gdi32.GetDIBits(mem, bmp, 0, h, buf, ctypes.byref(bih), 0)
    gdi32.SelectObject(mem, old)
    gdi32.DeleteObject(bmp)
    gdi32.DeleteDC(mem)
    user32.ReleaseDC(hwnd, hdc)
    if not ok:
        return None
    im = Image.new("RGB", (w, h))
    im.frombytes(buf.raw, "raw", "BGR", stride, 1)
    return im


def grab_foreground_screen(hwnd) -> Image.Image:
    user32.ShowWindow(hwnd, SW_RESTORE)
    user32.SetForegroundWindow(hwnd)
    time.sleep(0.4)
    rect = RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(rect))
    return ImageGrab_grab((rect.left, rect.top, rect.right, rect.bottom))


def ImageGrab_grab(bbox):
    from PIL import ImageGrab

    return ImageGrab.grab(bbox)


def is_mostly_black(img: Image.Image, threshold: float = 0.01) -> bool:
    small = img.resize((64, 64))
    px = list(small.getdata())
    bright = sum(1 for (r, g, b) in px if (r + g + b) > 24)
    return bright / len(px) < threshold


def capture_page(label: str, screen: str) -> bool:
    proc = subprocess.Popen([EXE, "--screen", screen], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        deadline = time.time() + 30
        hwnd = None
        while time.time() < deadline:
            hwnd = find_window(proc.pid)
            if hwnd:
                break
            time.sleep(0.5)
        if not hwnd:
            print(f"  ! window not found for {label}")
            return False
        time.sleep(5)  # let the page settle (covers, cards, animations)

        imgs = []
        pw = grab_print_window(hwnd)
        if pw:
            imgs.append(("printwindow", pw))
        fg = grab_foreground_screen(hwnd)
        imgs.append(("screen", fg))

        # Prefer PrintWindow output unless it came out black; fall back to screen grab.
        chosen = None
        for name, im in imgs:
            if not is_mostly_black(im):
                chosen = im
                print(f"  captured {label} via {name}")
                break
        if chosen is None:
            chosen = imgs[0][1]
            print(f"  captured {label} (possibly black)")

        out = os.path.join(SHOT_DIR, f"{screen}.png")
        chosen.save(out)
        return True
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()


def _label_font():
    from PIL import ImageFont

    candidates = [
        os.path.join(ROOT, "crates", "app", "assets", "fonts", "Inter-SemiBold.ttf"),
        os.path.join(ROOT, "crates", "app", "assets", "fonts", "Inter-Bold.ttf"),
        os.path.join(ROOT, "crates", "app", "assets", "fonts", "Inter-Regular.ttf"),
    ]
    for path in candidates:
        if os.path.exists(path):
            try:
                return ImageFont.truetype(path, 30)
            except Exception:
                pass
    return ImageFont.load_default()


def make_pdf():
    os.makedirs(SHOT_DIR, exist_ok=True)
    font = _label_font()
    pages = []
    for label, screen in PAGES:
        path = os.path.join(SHOT_DIR, f"{screen}.png")
        img = Image.open(path).convert("RGB")
        # Caption bar
        cap_h = 72
        canvas = Image.new("RGB", (img.width, img.height + cap_h), (11, 11, 11))
        canvas.paste(img, (0, cap_h))
        draw = ImageDraw.Draw(canvas)
        text = f"ai-dub  ·  {label}"
        draw.rectangle([24, 22, 32, 50], fill=(229, 9, 20))
        draw.text((44, 18), text, fill=(245, 245, 245), font=font)
        pages.append(canvas)
    pages[0].save(PDF_PATH, save_all=True, append_images=pages[1:], resolution=150.0)
    print(f"PDF written: {PDF_PATH}")


if __name__ == "__main__":
    os.makedirs(SHOT_DIR, exist_ok=True)
    if not os.path.exists(EXE):
        print(f"executable not found: {EXE}")
        sys.exit(1)
    ok = True
    for label, screen in PAGES:
        print(f"capturing {label} ...")
        if not capture_page(label, screen):
            ok = False
    if ok:
        make_pdf()
    else:
        print("some pages failed; PDF not written")
        sys.exit(1)
