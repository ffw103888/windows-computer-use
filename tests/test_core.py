"""Unit, WinRT OCR accuracy, and MCP handshake tests for windows-computer-use v2."""

from __future__ import annotations

import ctypes
from pathlib import Path
import tempfile
import unittest

from PIL import Image

from win_cu import code_runtime, demo_recorder, input_driver, mcp_server, ocr_engine
from win_cu.engine import DesktopEngine
from win_cu.models import Rect, UIElement


class TestModelsAndGeometry(unittest.TestCase):
    def test_rect_normalization_roundtrip(self) -> None:
        r = Rect(100, 50, 1100, 1050)  # 1000x1000
        self.assertEqual(r.point_to_normalized(600, 550), (500, 500))
        self.assertEqual(r.normalized_to_point(500, 500), (600, 550))
        sub = r.normalized_to_subrect(250, 250, 750, 750)
        self.assertEqual((sub.left, sub.top, sub.right, sub.bottom), (350, 300, 850, 800))

    def test_win32_input_struct_size_64bit(self) -> None:
        if ctypes.sizeof(ctypes.c_void_p) == 8:
            self.assertEqual(ctypes.sizeof(input_driver.INPUT), 40)

    def test_cross_popup_dedup_prefers_popup(self) -> None:
        popup_el = UIElement(
            id=0, name="确定", control_type="Button", short_type="Btn",
            rect=Rect(500, 500, 580, 530), norm_rect=(500, 500, 580, 530),
            norm_center=(540, 515), is_enabled=True, is_popup=True,
        )
        main_dup = UIElement(
            id=0, name="确定", control_type="Button", short_type="Btn",
            rect=Rect(501, 500, 581, 530), norm_rect=(501, 500, 581, 530),
            norm_center=(541, 515), is_enabled=True, is_popup=False,
        )
        cands = [main_dup, popup_el]
        cands.sort(key=lambda e: (0 if e.is_popup else 1, 0 if e.is_enabled else 1, 0 if (e.name or e.help_text) else 1, e.rect.area))
        deduped: list[UIElement] = []
        for cand in cands:
            cx, cy = cand.rect.center
            if not any(abs(cx - k.rect.center[0]) <= 8 and abs(cy - k.rect.center[1]) <= 8 for k in deduped):
                deduped.append(cand)
        self.assertEqual(len(deduped), 1)
        self.assertTrue(deduped[0].is_popup)

    def test_mcp_server_registers_all_sixteen_v3_tools(self) -> None:
        names = set(mcp_server.mcp._tool_manager._tools.keys())
        expected = {
            "desktop_windows",
            "desktop_observe",
            "desktop_find_text",
            "desktop_click_text",
            "desktop_wait_text",
            "desktop_click",
            "desktop_type",
            "desktop_hotkey",
            "desktop_drag",
            "desktop_scroll",
            "desktop_batch",
            "desktop_wait",
            "desktop_clipboard",
            "desktop_run_code",
            "desktop_reset",
            "desktop_demo",
        }
        self.assertTrue(expected.issubset(names), f"Missing MCP tools: {expected - names}")


class TestWinRTOcr(unittest.TestCase):
    def test_word_span_tight_rect_matching(self) -> None:
        words = [
            ocr_engine.OCRWord("常", Rect(100, 10, 112, 24)),
            ocr_engine.OCRWord("规", Rect(112, 10, 124, 24)),
            ocr_engine.OCRWord("配", Rect(150, 10, 162, 24)),
            ocr_engine.OCRWord("置", Rect(162, 10, 174, 24)),
            ocr_engine.OCRWord("内", Rect(200, 10, 212, 24)),
            ocr_engine.OCRWord("容", Rect(212, 10, 224, 24)),
        ]
        line = ocr_engine.OCRLine(
            text="常规 配置 内容",
            rect=Rect(100, 10, 224, 24),
            words=words,
        )
        hits = ocr_engine.find_query_in_lines([line], "配置")
        self.assertEqual(len(hits), 1)
        matched_txt, tight_rect, _full = hits[0]
        self.assertEqual(matched_txt, "配置")
        # Tight rect must target ONLY '配置' (150..174), NOT the whole line (100..224)!
        self.assertEqual((tight_rect.left, tight_rect.right), (150, 174))

    def test_real_geoscene_pro_screenshot_ocr(self) -> None:
        if not ocr_engine.is_available():
            self.skipTest("WinRT OCR not available")
        shot = Path(__file__).resolve().parent.parent / "benchmarks" / "v2_getcount_done.png"
        if not shot.exists():
            self.skipTest("Benchmark screenshot missing")
        im = Image.open(shot)
        # Crop right Geoprocessing pane (77%..100% X, 17%..97% Y)
        w, h = im.size
        crop_rect = Rect(int(w * 0.77), int(h * 0.17), w, int(h * 0.97))
        crop = im.crop((crop_rect.left, crop_rect.top, crop_rect.right, crop_rect.bottom))
        lines, ms = ocr_engine.recognize_image(crop, crop_rect)
        self.assertGreater(len(lines), 5)
        self.assertLess(ms, 2000)
        gp_hits = ocr_engine.find_query_in_lines(lines, "地理处理")
        self.assertGreaterEqual(len(gp_hits), 1)

    def test_fuzzy_ocr_matching_and_length_guard(self) -> None:
        # 1. Synthetic line "0 地图一 3D" -> fuzzy query "地图_3D" must hit >=0.66 and exclude "0"
        rect_zero = Rect(100, 10, 114, 26)
        rect_map = Rect(120, 10, 168, 26)
        rect_3d = Rect(172, 10, 196, 26)
        line_tab = ocr_engine.OCRLine(
            text="0 地图一 3D",
            rect=Rect(100, 10, 196, 26),
            words=[
                ocr_engine.OCRWord("0", rect_zero),
                ocr_engine.OCRWord("地图一", rect_map),
                ocr_engine.OCRWord("3D", rect_3d),
            ],
        )
        hits = ocr_engine.fuzzy_find_in_lines([line_tab], "地图_3D", min_ratio=0.66)
        self.assertGreaterEqual(len(hits), 1)
        matched_txt, tight_rect, _full, score = hits[0]
        self.assertGreaterEqual(score, 0.66)
        self.assertGreaterEqual(tight_rect.left, rect_map.left)
        self.assertNotIn("0", matched_txt)

        # 2. Synthetic misread banner "取计已亮成。" vs "获取计数已完成"
        banner_words = [
            ocr_engine.OCRWord(ch, Rect(200 + i * 14, 900, 212 + i * 14, 916))
            for i, ch in enumerate("取计已亮成。")
        ]
        line_banner = ocr_engine.OCRLine(
            text="取计已亮成。",
            rect=Rect(200, 900, 284, 916),
            words=banner_words,
        )
        banner_hits = ocr_engine.fuzzy_find_in_lines([line_banner], "获取计数已完成", min_ratio=0.5)
        self.assertGreaterEqual(len(banner_hits), 1)
        self.assertGreaterEqual(banner_hits[0][3], 0.6)

        # 3. 2-char query "分析" must be skipped by length guard (< 3)
        line_tab2 = ocr_engine.OCRLine(
            text="分祈",
            rect=Rect(50, 10, 80, 26),
            words=[ocr_engine.OCRWord("分祈", Rect(50, 10, 80, 26))],
        )
        self.assertEqual(ocr_engine.fuzzy_find_in_lines([line_tab2], "分析"), [])

    def test_text_tools_accept_window_selectors_and_fuzzy(self) -> None:
        import inspect
        for fn in (
            mcp_server.desktop_find_text,
            mcp_server.desktop_click_text,
            mcp_server.desktop_wait_text,
        ):
            params = inspect.signature(fn).parameters
            for expected in ("hwnd", "title_contains", "process_name", "fuzzy"):
                self.assertIn(expected, params, f"{fn.__name__} missing param {expected}")


class TestV3RuntimeAndDemoRecorder(unittest.TestCase):
    def test_persistent_code_runtime_state_inspect_and_reset(self) -> None:
        eng = DesktopEngine()
        rt = code_runtime.PersistentCodeRuntime(eng)

        # Call 1: bind persistent state and project via inspect()
        r1 = rt.run("x = 41\ninspect('hello-v3', x + 1)\nx + 1")
        self.assertTrue(r1.ok, r1.error)
        self.assertIn("42", r1.stdout)
        self.assertEqual(r1.inspected_texts, ["hello-v3", "42"])

        # Call 2: variable survives across calls
        r2 = rt.run("x * 2")
        self.assertTrue(r2.ok, r2.error)
        self.assertIn("82", r2.stdout)

        # Reset clears user vars while keeping `cua` alive
        msg = rt.reset()
        self.assertIn("reset", msg.lower())
        r3 = rt.run("hasattr(cua, 'click_text') and 'x' not in globals()")
        self.assertTrue(r3.ok, r3.error)
        self.assertIn("True", r3.stdout)

    def test_demo_recorder_annotated_png_srt_md_and_docx_export(self) -> None:
        shot = Path(__file__).resolve().parent.parent / "benchmarks" / "v2_getcount_done.png"
        if shot.exists():
            raw_img = Image.open(shot).convert("RGB")
        else:
            raw_img = Image.new("RGB", (1280, 720), (240, 244, 248))

        cap_rect = Rect(0, 0, raw_img.width, raw_img.height)
        with tempfile.TemporaryDirectory() as tmp:
            rec = demo_recorder.DemoRecorder()
            rec.start(tmp, title="GeoScene Pro 获取计数演示手册", record_video=False)
            rec.record_step(
                description="点击「分析」选项卡",
                action="click_text('分析')",
                capture_rect=cap_rect,
                target_rect=Rect(160, 35, 200, 62),
                target_point=(180, 49),
                raw_img=raw_img,
            )
            rec.record_step(
                description="点击「运行」执行工具并核对结果",
                action="click_text('运行')",
                capture_rect=cap_rect,
                target_rect=Rect(1820, 938, 1900, 968) if raw_img.width >= 1900 else Rect(900, 600, 980, 635),
                raw_img=raw_img,
            )
            out = rec.stop(build_docx=True)
            self.assertEqual(out["step_count"], 2)
            arts = out["artifacts"]
            self.assertTrue(Path(arts["steps_json"]).exists())
            self.assertTrue(Path(arts["subtitles_srt"]).exists())
            self.assertTrue(Path(arts["manual_md"]).exists())
            self.assertTrue(Path(arts["manual_docx"]).exists())
            srt_text = Path(arts["subtitles_srt"]).read_text(encoding="utf-8")
            self.assertIn("步骤 1：点击「分析」选项卡", srt_text)
            self.assertIn("-->", srt_text)
            ann_1 = Path(tmp) / "steps" / "step_001_annotated.png"
            self.assertTrue(ann_1.exists() and ann_1.stat().st_size > 1000)

    def test_v31_mimo_tts_routing_timeline_wav_and_ass_subtitles(self):
        import array
        import tempfile
        import wave
        from win_cu import demo_recorder, tts_engine

        self.assertEqual(
            tts_engine.resolve_mimo_base_url("tp-abc123"),
            "https://token-plan-cn.xiaomimimo.com/v1",
        )
        self.assertEqual(
            tts_engine.resolve_mimo_base_url("sk-abc123"),
            "https://api.xiaomimimo.com/v1",
        )

        with tempfile.TemporaryDirectory() as tmp:
            tdir = Path(tmp)
            # Create two 0.5s synthetic 24kHz PCM16 mono WAV clips
            c1 = tdir / "c1.wav"
            c2 = tdir / "c2.wav"
            for p in (c1, c2):
                with wave.open(str(p), "wb") as wf:
                    wf.setnchannels(1)
                    wf.setsampwidth(2)
                    wf.setframerate(24000)
                    wf.writeframes(array.array("h", [1000] * 12000).tobytes())

            # Intentionally request overlapping start times (0.2s and 0.3s) -> mixer must prevent overlap
            out_wav, intervals = tts_engine.build_timeline_wav(
                [(0.2, c1), (0.3, c2)],
                total_duration_s=2.0,
                out_wav=tdir / "master.wav",
            )
            self.assertTrue(out_wav.exists())
            self.assertEqual(len(intervals), 2)
            self.assertGreaterEqual(intervals[1][0], intervals[0][1])
            dur, rate, ch = tts_engine.read_wav_info(out_wav)
            self.assertGreaterEqual(dur, 2.0)
            self.assertEqual(rate, 24000)
            self.assertEqual(ch, 1)

            ass_path = demo_recorder.write_ass_subtitles(
                [(0.2, 1.5, "这是一条用于检验自动换行的中文教程字幕测试文本，确保中文字幕渲染清晰无乱码。")],
                tdir / "subs.ass",
            )
            ass_txt = ass_path.read_text(encoding="utf-8-sig")
            self.assertIn("Microsoft YaHei", ass_txt)
            self.assertGreaterEqual(ass_txt.count("Dialogue:"), 2)

            # Verify DP silence-valley splitter cleanly slices a synthetic 3-sentence take
            sr = 24000
            tone_1s = [3000] * sr
            sil_04s = [0] * int(sr * 0.4)
            synth = array.array("h", [0] * int(sr * 0.1) + tone_1s + sil_04s + tone_1s + sil_04s + tone_1s + [0] * int(sr * 0.1))
            segs = tts_engine.split_samples_by_silences(
                synth,
                sample_rate=sr,
                texts=["第一句话测试。", "第二句话测试。", "第三句话测试。"],
            )
            self.assertIsNotNone(segs)
            assert segs is not None
            self.assertEqual(len(segs), 3)
            for seg in segs:
                dur_s = len(seg) / float(sr)
                self.assertGreater(dur_s, 0.85)
                self.assertLess(dur_s, 1.25)


class TestV04CoordinateSafetyAndAdaptiveEngine(unittest.TestCase):
    def test_v04_tooltip_does_not_expand_capture_rect(self) -> None:
        from unittest import mock
        from win_cu.models import WindowInfo

        eng = DesktopEngine()
        main_win = WindowInfo(
            hwnd=1001, pid=4242, process_name="App.exe", title="Main",
            class_name="CustomWnd", rect=Rect(0, 0, 1920, 1040),
            is_minimized=False, is_maximized=True, is_foreground=True,
            is_elevated=False, uipi_blocked=False, is_tooltip=False,
        )
        tooltip_win = WindowInfo(
            hwnd=1002, pid=4242, process_name="App.exe", title="",
            class_name="CustomWnd", rect=Rect(1400, 990, 1880, 1080),
            is_minimized=False, is_maximized=False, is_foreground=False,
            is_elevated=False, uipi_blocked=False, is_tooltip=True,
        )
        menu_win = WindowInfo(
            hwnd=1003, pid=4242, process_name="App.exe", title="ContextMenu",
            class_name="MenuWnd", rect=Rect(1400, 990, 1880, 1080),
            is_minimized=False, is_maximized=False, is_foreground=False,
            is_elevated=False, uipi_blocked=False, is_tooltip=False,
        )

        vs = Rect(0, 0, 1920, 1080)
        with (
            mock.patch.object(eng, "resolve_window", return_value=main_win),
            mock.patch("win_cu.win32_api.get_virtual_screen_rect", return_value=vs),
            mock.patch("win_cu.win32_api.list_pid_windows", return_value=[main_win, tooltip_win]),
        ):
            _w, base_r, cap_r, _z, targets, popups = eng._resolve_capture_context(scope="window")
            # Hover tooltip MUST NOT expand capture_rect from 1040 -> 1080!
            self.assertEqual(base_r, Rect(0, 0, 1920, 1040))
            self.assertEqual(cap_r, Rect(0, 0, 1920, 1040))
            self.assertEqual(popups, 0)
            self.assertEqual(targets, [(1001, False)])

        with (
            mock.patch.object(eng, "resolve_window", return_value=main_win),
            mock.patch("win_cu.win32_api.get_virtual_screen_rect", return_value=vs),
            mock.patch("win_cu.win32_api.list_pid_windows", return_value=[main_win, menu_win]),
        ):
            _w, base_r, cap_r, _z, targets, popups = eng._resolve_capture_context(scope="window")
            # Genuine interactive menu popup still expands capture_rect while base_rect stays clean!
            self.assertEqual(base_r, Rect(0, 0, 1920, 1040))
            self.assertEqual(cap_r, Rect(0, 0, 1920, 1080))
            self.assertEqual(popups, 1)
            self.assertIn((1003, True), targets)

    def test_v04_stateless_coord_spaces_and_text_match_coords(self) -> None:
        from unittest import mock
        from win_cu.models import Observation, TextMatch, WindowInfo

        eng = DesktopEngine()
        main_win = WindowInfo(
            hwnd=2001, pid=9000, process_name="App.exe", title="App",
            class_name="Wnd", rect=Rect(0, 0, 1920, 1040),
            is_minimized=False, is_maximized=True, is_foreground=True,
            is_elevated=False,
        )
        # Simulate a prior zoomed ROI observation (right pane only)
        eng.last_observation = Observation(
            timestamp=1.0,
            capture_rect=Rect(1500, 200, 1920, 800),
            image_width=420,
            image_height=600,
            annotated_image_path="roi.png",
            target_window=main_win,
            base_rect=Rect(0, 0, 1920, 1040),
            is_zoomed=True,
        )

        # 1. space='px' always maps raw physical screen pixels directly
        px, py, _ = eng.resolve_point(x=1234, y=567, space="px")
        self.assertEqual((px, py), (1234, 567))

        # 2. space='window' ignores the stale ROI zoom and resolves against 1920x1040!
        with (
            mock.patch.object(eng, "resolve_window", return_value=main_win),
            mock.patch("win_cu.win32_api.get_virtual_screen_rect", return_value=Rect(0, 0, 1920, 1080)),
        ):
            wx, wy, _ = eng.resolve_point(x=500, y=500, space="window")
            self.assertAlmostEqual(wx, 960, delta=2)
            self.assertAlmostEqual(wy, 520, delta=2)

        # 3. space='last' preserves backward-compatible ROI mapping
        lx, ly, _ = eng.resolve_point(x=500, y=500, space="last")
        self.assertAlmostEqual(lx, 1710, delta=2)
        self.assertAlmostEqual(ly, 500, delta=2)

        # 4. TextMatch auto-populates screen_center and exposes window_norm_center
        tm = TextMatch(
            text="Run", line_text="Run", rect=Rect(1800, 960, 1900, 1000),
            norm_center=(850, 900), window_norm_center=(964, 942),
        )
        self.assertEqual(tm.screen_center, (1850, 980))
        self.assertIn("win=(964,942)", tm.compact_line(1))
        self.assertIn("px=(1850,980)", tm.compact_line(1))

    def test_v04_adaptive_zero_uia_skip_and_popup_preservation(self) -> None:
        from win_cu.models import WindowInfo

        eng = DesktopEngine()
        gpu_win = WindowInfo(
            hwnd=3001, pid=7777, process_name="CustomEngine.exe", title="Editor",
            class_name="CustomGPUWindow", rect=Rect(0, 0, 1920, 1040),
            is_minimized=False, is_maximized=True, is_foreground=True,
            is_elevated=False,
        )
        targets = [(3001, False), (3002, True)]

        # Before 2 zero-element full-window probes, main HWND is kept
        self.assertEqual(eng._filter_uia_targets(gpu_win, targets), targets)
        eng._record_uia_probe(gpu_win, is_zoomed=False, popup_count=0, element_count=0)
        self.assertEqual(eng._filter_uia_targets(gpu_win, targets), targets)

        # After 2nd consecutive zero-UIA probe, main HWND is skipped while popup HWND is preserved!
        eng._record_uia_probe(gpu_win, is_zoomed=False, popup_count=0, element_count=0)
        self.assertEqual(eng._filter_uia_targets(gpu_win, targets), [(3002, True)])

        # reset_adaptive_cache() clears learned skips
        eng.reset_adaptive_cache()
        self.assertEqual(eng._filter_uia_targets(gpu_win, targets), targets)

    def test_v04_observation_repr_truncates_image_bytes(self) -> None:
        from win_cu.models import Observation

        obs = Observation(
            timestamp=1.0,
            capture_rect=Rect(0, 0, 1920, 1040),
            image_width=1280,
            image_height=693,
            annotated_image_path="shot.png",
            annotated_image_bytes=b"\x89PNG" + b"0" * (512 * 1024 - 4),
            image_format="png",
        )
        rep = repr(obs)
        self.assertLess(len(rep), 320)
        self.assertIn("<bytes: 512.0KB>", rep)
        self.assertNotIn("\\x89PNG", rep)

    def test_v04_dark_ui_ocr_preprocessing_and_facade_px_helpers(self) -> None:
        from PIL import ImageStat

        # Dark image (mean luminance ~28) must invert cleanly to light background for WinRT OCR
        dark = Image.new("RGB", (200, 60), (24, 28, 34))
        enhanced = ocr_engine.preprocess_for_ocr(dark)
        self.assertGreater(ImageStat.Stat(enhanced).mean[0], 180.0)

        # Facade exposes click_px, drag_px, type_px, scroll_px and MCP tools accept `space`
        import inspect
        eng = DesktopEngine()
        fac = code_runtime.CuaFacade(eng)
        for m in ("click_px", "drag_px", "type_px", "scroll_px"):
            self.assertTrue(hasattr(fac, m), f"CuaFacade missing {m}")
        for fn in (mcp_server.desktop_click, mcp_server.desktop_type, mcp_server.desktop_drag, mcp_server.desktop_scroll):
            self.assertIn("space", inspect.signature(fn).parameters)


if __name__ == "__main__":
    unittest.main()
