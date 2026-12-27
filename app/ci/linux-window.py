"""The GPUI app on Linux in a real X window, on a throwaway core with fake agents only.

python3 -I ci/linux-window.py --app APP --core CORE --agent FAKE_AGENT --seed FAKE_CHAT --out DIR [--browser [--input]]

The arguments are desk-checks.py's, run under an X server and a window manager (DISPLAY set). L1 opens the app
and checks it shows a window with the seeded chat. With --browser, the fake agent shows a page with
page_show, which must leave a card in the chat that brings the page's tab forward on the agent's desk (L6), where its page must be drawn (L10), and L2 has it open a desk browser tab on a local page
through the agent browser tool, whose answer must report the desktop viewport an agent's tab is held at; with --input as well, L4 has it type into the page's field,
press a key there and read the field back, L5 has the page ask a prompt the person sees in a dialog and the agent
answers, L9 records the tab for a few seconds and checks the video with ffprobe, and L3 clicks a link there, all
with the same tools. L7 starts the app again with a sikemux:// link to
a chat not in front, which must hand it to the running window and quit; L8, on a session bus with the desktop portal,
turns GNOME's animations off and on and needs the app's reduce-motion to follow. L2 and L4 also need the page drawn in their capture,
not a black or blank area. Each leaves a capture of the window in DIR. Exits 1 when any check fails.
"""

import argparse
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import time
import urllib.parse
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("desk_checks", HERE / "desk-checks.py")
desk = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desk)


def windows(pid):
    shown = subprocess.run(["xdotool", "search", "--onlyvisible", "--pid", str(pid)], capture_output=True, text=True)
    return shown.stdout.split()


def launch(run):
    time.sleep(3)
    state = run.state() or {}
    pane = (state.get("spots") or {}).get(f"pane-Agent-{run.agent}")
    shown = windows(run.app.pid)
    run.report("L1", bool(shown) and bool(pane), f"X windows of the app: {shown or 'none'}; chat pane {pane or 'not drawn'}; window {state.get('window')}")


def spread(shot, box):
    """The mean and standard deviation of a box's grey levels in a capture, from 0 to 1."""
    width, height, x, y = box
    said = subprocess.run(["convert", shot, "-crop", f"{width}x{height}+{x}+{y}", "+repage", "-colorspace", "Gray",
                           "-format", "%[fx:mean] %[fx:standard_deviation]", "info:"], capture_output=True, text=True).stdout.split()
    return tuple(map(float, said)) if len(said) == 2 else (0.0, 0.0)


def page_drawn(run, name):
    """Captures the window as `name` until the desk's page area shows the page: varied over the whole area and
    in the band its heading sits in. Says whether it did, and what the area held."""
    seen = ["no page on the desk"]

    def look():
        bounds = run.desk().get("pageBounds")
        run.capture(name)
        shot = run.out / f"{name}.png"
        if not bounds or not shot.exists():
            return None
        window = (run.state() or {}).get("window")
        if not window:
            return None
        pixels = subprocess.run(["identify", "-format", "%w", shot], capture_output=True, text=True).stdout
        scale = int(pixels) / window[0]
        x, y, width, height = (round(value * scale) for value in bounds)
        mean, whole = spread(shot, (width, height, x, y))
        _, heading = spread(shot, (width, min(height, round(80 * scale)), x, y))
        seen[0] = f"page area {width}x{height}+{x}+{y}: mean {mean:.2f}, spread {whole:.3f}, heading band spread {heading:.3f}"
        return whole > 0.01 and heading > 0.05

    return bool(desk.until(look, 10)), seen[0]


def shown_in_chat(run):
    # A file to put over the page later, opened first since the turn's answer would push the card out of the chat.
    path = str(run.root / "project/a.txt")
    run.prompt(desk.json_tool("ui.open", {"kind": "file", "path": path}))
    said = run.prompt("show " + json.dumps({"path": str(run.root / "site/shown.html"), "title": "Kit shown"}))
    card = lambda: next((frame for name, frame in ((run.state() or {}).get("spots") or {}).items()
                         if name.startswith("page-card-")), None)

    def loaded():
        page = desk.active_page(run.desk())
        return page if page.get("title") == "Kit shown page" and not page.get("loading") else None

    def in_front():
        return loaded() if not run.desk().get("front") else None

    # The file is in front, so the page loads behind it.
    asked = time.time()
    page = desk.until(loaded, 40) or {}
    waited = f"its desk tab loaded {time.time() - asked:.1f} s after it was shown" if page else "no desk tab loaded it"
    desk.show_kind(run, "files")
    over = desk.in_view(run, f"desk-item-{run.agent}-a.txt")
    if over:
        x, y = desk.middle(over)
        run.drive(f"click {x:.0f} {y:.0f}", "wait 1")
    covered = desk.until(lambda: (run.desk().get("front") or {}).get("file") == path, 20)
    last = {}

    def settled_card():
        frame, now = card(), time.time()
        if frame != last.get("frame"):
            last.update(frame=frame, since=now)
        return frame if frame and now - last["since"] >= 1 else None

    # The reply's last lines can still push the card up after it first shows, so click it only once it holds still.
    carded = desk.until(settled_card, 10)
    if carded:
        x, y = desk.middle(carded)
        run.drive(f"click {x:.0f} {y:.0f}", "wait 1")
    forward = desk.until(in_front, 10) if carded and covered else None
    copies = [other for other in desk.pages(run.desk()) if other.get("title") == "Kit shown page"]
    run.report("L6", said.startswith("tool answered") and bool(page) and bool(forward) and len(copies) == 1,
               f"page_show answered {said[:120]!r}; {waited}; the chat's card {carded}; a file {'covered it' if covered else 'never covered it'}, "
               f"and the click {'brought it forward' if forward else 'did not'}, in {len(copies)} tab(s)")
    drawn, seen = page_drawn(run, "L10") if forward else (False, "")
    run.report("L10", drawn, seen)


def page_from_tool(run):
    said = run.prompt(desk.json_tool("browser.navigate", {"url": f"{run.site}/page.html"}))
    page = desk.until(lambda: (lambda page: page if page.get("url", "").endswith("/page.html") and not page.get("loading") else None)(desk.active_page(run.desk())), 20) or {}
    drawn, seen = page_drawn(run, "L2")
    reported = desk.answered(said).get("viewport") or {}
    frame = run.desk().get("pageBounds") or [0, 0, 0, 0]
    # Linux holds the size by zooming the page, which rounds it by a few pixels.
    fits = all(abs((reported.get(side) or 0) - wanted) <= wanted / 100
               for side, wanted in (("width", 1440), ("height", 900)))
    run.say("L2", "PASS" if page and drawn and fits else "FAIL",
            f"browser.navigate answered {said[:160]!r}; the desk's page {page.get('url')} titled {page.get('title')!r}; "
            f"it reported a {reported.get('width')}x{reported.get('height')} viewport, wanting 1440x900, in a "
            f"{round(frame[2])}x{round(frame[3])} page area; {seen}")


def typing_from_tool(run):
    typed = desk.answered(run.prompt(desk.json_tool("browser.type", {"selector": "input", "text": "hello linux"})))
    run.prompt(desk.json_tool("browser.press", {"key": "Backspace"}))
    read = desk.answered(run.prompt(desk.json_tool("browser.evaluate", {"script": "document.querySelector('input').value"})))
    drawn, seen = page_drawn(run, "L4")
    run.say("L4", "PASS" if typed.get("value") == "hello linux" and read.get("result") == "hello linu" and drawn else "FAIL",
            f"browser.type left {typed.get('value')!r}; after Backspace the field holds {read.get('result')!r}; {seen}")


def dialog_from_tool(run):
    before = windows(run.app.pid)
    run.prompt(desk.json_tool("browser.evaluate", {"script": "setTimeout(() => { window.answer = prompt('Your name?', 'nobody') }, 500), 'asked'"}))
    shown = desk.until(lambda: desk.spot(run, "page-dialog"), 10)
    extra_windows = [window for window in windows(run.app.pid) if window not in before]
    run.capture("L5-shown")
    said = run.prompt(desk.json_tool("browser.dialog", {"accept": True, "text": "linux"}))
    gone = desk.until(lambda: not desk.spot(run, "page-dialog"), 10)
    told = run.prompt(desk.json_tool("browser.evaluate", {"script": "window.answer"}))
    read = desk.answered(told)
    run.report("L5", bool(shown) and not extra_windows and bool(gone) and read.get("result") == "linux",
               f"inline dialog {shown or 'never showed'}, extra X windows {extra_windows or 'none'}, "
               f"{'gone' if gone else 'still open'} after browser.dialog answered "
               f"{said[:120]!r}; reading the page's prompt answered {told[:160]!r}")


def recording_from_tool(run):
    started = desk.answered(run.prompt(desk.json_tool("browser.record", {})))
    time.sleep(3)
    stopped = desk.answered(run.prompt(desk.json_tool("browser.record", {"stop": True})))
    path = stopped.get("path") or ""
    probe = subprocess.run(["ffprobe", "-v", "error", "-count_frames", "-show_entries",
                            "stream=codec_name,nb_read_frames:format=duration", "-of", "json", path],
                           capture_output=True, text=True)
    found = json.loads(probe.stdout or "{}")
    stream = (found.get("streams") or [{}])[0]
    seconds = float((found.get("format") or {}).get("duration") or 0)
    frames = int(stream.get("nb_read_frames") or 0)
    run.report("L9", bool(started.get("recording")) and seconds >= 2 and frames >= 10,
               f"browser.record started {started.get('path')!r} and stopped at {path!r}: "
               f"{stream.get('codec_name')} for {seconds:.1f}s, {frames} frames")


def click_from_tool(run):
    said = run.prompt(desk.json_tool("browser.click", {"text": "Go to the second page"}))
    page = desk.until(lambda: (lambda page: page if page.get("url", "").endswith("/page2.html") else None)(desk.active_page(run.desk())), 20) or {}
    run.report("L3", bool(page), f"browser.click answered {said[:160]!r}; the desk's page after it {page.get('url')}")


def link_handoff(run):
    front = run.agent
    other = next((agent for agent in run.agents if agent != front), None)
    chats = (json.loads(path.read_text()) for path in (run.root / "data/chats").glob("*.json"))
    launch = next((chat["launch"] for chat in chats if (chat.get("launch") or {}).get("agentId") == other), None)
    if not launch:
        run.report("L7", False, f"no saved chat for a seeded agent behind {front}")
        return
    link = f"sikemux://agent/{launch['provider']}/{launch['resumeId']}?project={urllib.parse.quote(launch['cwd'])}"
    before = run.strip().get("active")
    log = open(run.root / "second-start.log", "w")
    second = subprocess.Popen([run.app_exe, link], env={**run.env, "SIKEMUX_CORE_SOCKET": str(run.socket)}, stdout=log, stderr=subprocess.STDOUT)
    try:
        code = second.wait(10)
    except subprocess.TimeoutExpired:
        second.kill()
        code = None
    followed = desk.until(lambda: run.strip().get("active") == f"agent:{other}", 10)
    run.report("L7", code == 0 and before != f"agent:{other}" and bool(followed),
               f"the second start with {link} {'was still running after 10 s' if code is None else f'exited {code}'}; "
               f"the front tab went from {before!r} to {run.strip().get('active')!r}, wanted 'agent:{other}'")


def follows_motion(run):
    if not (shutil.which("gsettings") and os.environ.get("DBUS_SESSION_BUS_ADDRESS")):
        run.leave("L8", "needs a session bus with the desktop portal and gsettings")
        return
    motion = lambda: ((run.state() or {}).get("sky") or {}).get("reduceMotion")
    animations = lambda on: subprocess.run(["gsettings", "set", "org.gnome.desktop.interface", "enable-animations", on],
                                           capture_output=True, text=True).stderr.strip()
    before = motion()
    off = animations("false")
    still = desk.until(lambda: motion() is True, 10)
    on = animations("true")
    moving = desk.until(lambda: motion() is False, 10)
    run.report("L8", before is False and bool(still) and bool(moving),
               f"reduceMotion {before} at the start, {'true' if still else 'unchanged'} with animations off{f' ({off})' if off else ''}, "
               f"{'false again' if moving else 'unchanged'} with them on{f' ({on})' if on else ''}")


def main():
    parser = argparse.ArgumentParser()
    for name in ("app", "core", "agent", "seed", "out"):
        parser.add_argument(f"--{name}", required=True)
    parser.add_argument("--browser", action="store_true")
    parser.add_argument("--input", action="store_true")
    options = parser.parse_args()
    options.only, options.window, options.behind = "", None, False
    run = desk.Run(options)
    try:
        run.set_up()
        launch(run)
        if options.browser:
            page_from_tool(run)
        else:
            run.leave("L6", "waits for the Linux browser (pass --browser once it draws a page)")
            run.leave("L2", "waits for the Linux browser (pass --browser once it draws a page)")
        if options.browser and options.input:
            typing_from_tool(run)
            dialog_from_tool(run)
            recording_from_tool(run)
            click_from_tool(run)
        else:
            run.leave("L4", "waits for input in the Linux browser (pass --browser --input once keys reach a page)")
            run.leave("L5", "waits for input in the Linux browser (pass --browser --input once dialogs reach the agent)")
            run.leave("L9", "waits for input in the Linux browser (pass --browser --input to record a tab)")
            run.leave("L3", "waits for input in the Linux browser (pass --browser --input once clicks reach a page)")
        if options.browser:
            shown_in_chat(run)
        link_handoff(run)
        follows_motion(run)
    finally:
        run.tear_down()
    (run.out / "results.json").write_text(json.dumps(run.results, indent=1))
    sys.exit(1 if any(word == "FAIL" for _, word, _ in run.results) else 0)


if __name__ == "__main__":
    main()
