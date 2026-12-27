import re
import subprocess
import time

ANSWERS = [
    ("permission_deny_button",),
    ("permission_allow_foreground_only_button", "permission_allow_button"),
]


def adb(*args):
    return subprocess.run(["adb", *args], capture_output=True, text=True, timeout=60).stdout


def centre(dump, ids):
    for node in re.findall(r"<node [^>]*>", dump):
        if not any(f'resource-id="com.android.permissioncontroller:id/{name}"' in node for name in ids):
            continue
        left, top, right, bottom = map(int, re.search(r'bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"', node).groups())
        return (left + right) // 2, (top + bottom) // 2
    return None


def main():
    deadline = time.time() + 2400
    for ids in ANSWERS:
        while time.time() < deadline:
            time.sleep(2)
            adb("shell", "uiautomator", "dump", "/sdcard/ui.xml")
            point = centre(adb("shell", "cat", "/sdcard/ui.xml"), ids)
            if point:
                time.sleep(4)
                adb("shell", "input", "tap", str(point[0]), str(point[1]))
                print(f"tapped {ids[0]}", flush=True)
                time.sleep(2)
                break


main()
