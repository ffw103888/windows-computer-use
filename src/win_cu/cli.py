"""CLI entry point for local debugging and verification of Windows Desktop Computer Use."""

from __future__ import annotations

import argparse
import json
import sys

from .engine import DesktopEngine


def main(argv: list[str] | None = None) -> int:
    # Ensure UTF-8 stdout on Windows PowerShell
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    parser = argparse.ArgumentParser(
        prog="win-cu", description="Windows Desktop Computer Use CLI"
    )
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_win = sub.add_parser("windows", help="List visible desktop windows")
    p_win.add_argument("--proc", default=None, help="Filter by process name")
    p_win.add_argument("--title", default=None, help="Filter by window title")

    p_focus = sub.add_parser("focus", help="Focus/maximize/restore a window")
    p_focus.add_argument("--hwnd", type=int, default=None)
    p_focus.add_argument("--proc", default=None)
    p_focus.add_argument("--title", default=None)
    p_focus.add_argument("--action", default="focus")

    p_obs = sub.add_parser("observe", help="Capture annotated screenshot + UIA elements")
    p_obs.add_argument("--scope", default="window", choices=["window", "monitor", "screen"])
    p_obs.add_argument("--hwnd", type=int, default=None)
    p_obs.add_argument("--proc", default=None)
    p_obs.add_argument("--title", default=None)
    p_obs.add_argument("--focus", action="store_true")
    p_obs.add_argument("--region", nargs=4, type=float, default=None, metavar=("X1", "Y1", "X2", "Y2"))
    p_obs.add_argument("--grid", action="store_true")
    p_obs.add_argument("--no-som", action="store_true")
    p_obs.add_argument("--no-uia", action="store_true")
    p_obs.add_argument("--max-elements", type=int, default=100)
    p_obs.add_argument("--max-dim", type=int, default=1280)
    p_obs.add_argument("--lossless", action="store_true")

    p_click = sub.add_parser("click", help="Click by normalized x y (after focusing optional target)")
    p_click.add_argument("--proc", default=None)
    p_click.add_argument("--title", default=None)
    p_click.add_argument("--x", type=float, required=True)
    p_click.add_argument("--y", type=float, required=True)
    p_click.add_argument("--button", default="left")
    p_click.add_argument("--clicks", type=int, default=1)

    p_type = sub.add_parser("type", help="Type text into focused window")
    p_type.add_argument("text")
    p_type.add_argument("--clear", action="store_true")
    p_type.add_argument("--enter", action="store_true")
    p_type.add_argument("--method", default="auto")

    p_hk = sub.add_parser("hotkey", help="Send hotkey like ctrl+s")
    p_hk.add_argument("keys")

    p_batch = sub.add_parser("batch", help="Execute JSON array of actions against an observed window")
    p_batch.add_argument("--proc", default=None)
    p_batch.add_argument("--title", default=None)
    p_batch.add_argument("--actions", required=True, help="JSON array string")

    args = parser.parse_args(argv)
    eng = DesktopEngine()

    if args.cmd == "windows":
        wins = eng.list_windows(process_filter=args.proc, title_filter=args.title)
        for w in wins:
            print(w.compact_line())
        return 0

    if args.cmd == "focus":
        ok, _win, msg = eng.manage_window(
            action=args.action,
            hwnd=args.hwnd,
            process_name=args.proc,
            title_contains=args.title,
        )
        print(msg)
        return 0 if ok else 1

    if args.cmd == "observe":
        obs = eng.observe(
            scope=args.scope,
            hwnd=args.hwnd,
            process_name=args.proc,
            title_contains=args.title,
            region=args.region,
            focus_first=args.focus,
            include_uia=not args.no_uia,
            draw_som=not args.no_som,
            draw_grid=args.grid,
            max_elements=args.max_elements,
            max_dim=args.max_dim,
            lossless=args.lossless,
        )
        print(eng.format_observation_text(obs))
        return 0

    if args.cmd == "click":
        if args.proc or args.title:
            eng.manage_window("focus", process_name=args.proc, title_contains=args.title)
            eng.observe(scope="window", process_name=args.proc, title_contains=args.title, include_uia=False)
        print(eng.click(x=args.x, y=args.y, button=args.button, clicks=args.clicks))
        return 0

    if args.cmd == "type":
        print(eng.type_text(args.text, clear_first=args.clear, press_enter=args.enter, method=args.method))
        return 0

    if args.cmd == "hotkey":
        print(eng.hotkey(args.keys))
        return 0

    if args.cmd == "batch":
        if args.proc or args.title:
            eng.manage_window("focus", process_name=args.proc, title_contains=args.title)
            eng.observe(scope="window", process_name=args.proc, title_contains=args.title)
        actions = json.loads(args.actions)
        for line in eng.execute_batch(actions):
            print(line)
        return 0

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
