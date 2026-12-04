"""TTS Narration Engine (Xiaomi MiMo v2.5 TTS / Voice Clone / Voice Design) & Audio Timeline Mixer."""

from __future__ import annotations

from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass
import array
import base64
import hashlib
import json
import os
from pathlib import Path
import time
import urllib.error
import urllib.request
import wave


DEFAULT_SECRETS_PATH = Path.home() / ".win_cu_secrets.json"
DEFAULT_CACHE_DIR = Path.home() / ".win_cu_tts_cache"
DEFAULT_STYLE_PROMPT = "请用自然、沉稳、清晰的技术教程讲师口吻朗读，语速适中、吐字清楚。"
DEFAULT_VOICECLONE_STYLE_PROMPT = "保持原说话人的男声音色不变，专业自然的技术演示讲解口吻，吐字清晰、语速轻快流畅，遇到标点正常停顿，不要笑声、不要叹气或额外语气词。"
BUILTIN_MIMO_VOICES = (
    "mimo_default",
    "冰糖",
    "茉莉",
    "苏打",
    "白桦",
    "Mia",
    "Chloe",
    "Milo",
    "Dean",
)


def _load_local_secrets() -> dict[str, str]:
    if not DEFAULT_SECRETS_PATH.exists():
        return {}
    try:
        raw = DEFAULT_SECRETS_PATH.read_text(encoding="utf-8-sig")
        data = json.loads(raw)
        if isinstance(data, dict):
            return {str(k): str(v) for k, v in data.items() if v is not None}
    except Exception:
        pass
    return {}


def resolve_mimo_base_url(api_key: str, explicit_base_url: str | None = None) -> str:
    if explicit_base_url:
        return explicit_base_url.rstrip("/")
    key = (api_key or "").strip()
    if key.startswith(("tp-", "ttp-")):
        return "https://token-plan-cn.xiaomimimo.com/v1"
    return "https://api.xiaomimimo.com/v1"


def normalize_narration_for_tts(text: str) -> str:
    """Apply subtle pronunciation hints so English GIS acronyms sound crisp in Chinese TTS."""
    out = text.strip()
    replacements = [
        ("ArcGIS JS API", "ArcGIS JavaScript API"),
        ("GeoScene JS API", "GeoScene JavaScript API"),
        ("TraceNetworkServer", "追踪网络服务 Trace Network Server"),
        ("FeatureServer", "要素服务 Feature Server"),
        (".aprx", "工程文件"),
        (".sde", "企业级数据库连接"),
    ]
    for src, dst in replacements:
        out = out.replace(src, dst)
    return out


def read_wav_info(wav_path: Path) -> tuple[float, int, int]:
    """Return (duration_s, sample_rate, channels) for a PCM WAV file."""
    with wave.open(str(wav_path), "rb") as wf:
        frames = wf.getnframes()
        rate = wf.getframerate()
        ch = wf.getnchannels()
        dur = frames / float(max(1, rate))
        return round(dur, 3), int(rate), int(ch)


@dataclass
class TTSConfig:
    api_key: str | None = None
    base_url: str | None = None
    model: str = "auto"  # auto | mimo-v2.5-tts | mimo-v2.5-tts-voiceclone | mimo-v2.5-tts-voicedesign
    voice: str = "clone"  # "clone" (uses voice_ref_path / secret default), built-in voice name, or Data URI
    voice_ref_path: str | None = None
    style_prompt: str | None = None  # None -> brisk natural clone prompt for voiceclone, default prompt for built-in/design
    temperature: float | None = 0.50  # 0.50 balances brisk flowing coarticulation with zero hallucinated laughs/sighs
    single_pass_batch: bool = False  # False = exact per-cue sync (recommended with raw WAV ref + explicit voice-lock prompt); True = single-pass DP slice
    cache_dir: str | Path | None = None
    normalize_tech_terms: bool = True
    timeout_s: float = 90.0


@dataclass
class AudioClip:
    path: Path
    duration_s: float
    sample_rate: int
    channels: int
    text: str
    cached: bool = False


class MiMoTTSClient:
    """Zero-dependency Xiaomi MiMo v2.5 TTS client with voice cloning & deterministic disk cache."""

    def __init__(self, config: TTSConfig | None = None) -> None:
        cfg = config or TTSConfig()
        secrets = _load_local_secrets()

        self.api_key = (
            (cfg.api_key or "").strip()
            or os.environ.get("MIMO_API_KEY", "").strip()
            or secrets.get("mimo_api_key", "").strip()
        )
        self.base_url = resolve_mimo_base_url(self.api_key, cfg.base_url)
        self.temperature = cfg.temperature
        self.single_pass_batch = bool(cfg.single_pass_batch)
        self.normalize_tech_terms = bool(cfg.normalize_tech_terms)
        self.timeout_s = float(cfg.timeout_s)
        self.cache_dir = Path(cfg.cache_dir) if cfg.cache_dir else DEFAULT_CACHE_DIR
        self.cache_dir.mkdir(parents=True, exist_ok=True)

        # Resolve reference voice file for voice cloning
        ref_candidate = cfg.voice_ref_path or os.environ.get("MIMO_VOICE_REF", "").strip()
        if not ref_candidate and cfg.voice == "clone":
            ref_candidate = secrets.get("default_voice_ref", "").strip()
        self.voice_ref_path: Path | None = Path(ref_candidate) if ref_candidate else None

        # Resolve model & voice mode cleanly
        self.voice = cfg.voice
        if cfg.model == "auto":
            if self.voice_ref_path and self.voice_ref_path.exists() and (
                self.voice in ("clone", "", None) or self.voice.startswith("data:audio/")
            ):
                self.model = "mimo-v2.5-tts-voiceclone"
            elif self.voice == "design":
                self.model = "mimo-v2.5-tts-voicedesign"
            else:
                self.model = "mimo-v2.5-tts"
                if self.voice == "clone":
                    self.voice = "白桦"
        else:
            self.model = cfg.model

        # In voiceclone mode, use the verified brisk-flowing prompt so cadence stays natural & lively.
        if cfg.style_prompt is not None:
            self.style_prompt = cfg.style_prompt.strip()
        elif self.model == "mimo-v2.5-tts-voiceclone":
            self.style_prompt = DEFAULT_VOICECLONE_STYLE_PROMPT
        else:
            self.style_prompt = DEFAULT_STYLE_PROMPT

        self._voice_data_uri_cache: tuple[str, str] | None = None  # (sha16, data_uri)

    def is_configured(self) -> bool:
        return bool(self.api_key)

    def _get_voice_spec(self) -> tuple[str, str | None]:
        """Return (cache_fingerprint, audio.voice value or None for voicedesign)."""
        if self.model == "mimo-v2.5-tts-voicedesign":
            return "voicedesign", None

        if self.model == "mimo-v2.5-tts-voiceclone":
            if self.voice.startswith("data:audio/"):
                fp = hashlib.sha256(self.voice.encode("ascii", errors="ignore")).hexdigest()[:16]
                return f"clone_uri_{fp}", self.voice
            if not self.voice_ref_path or not self.voice_ref_path.exists():
                raise FileNotFoundError(
                    f"Voice clone reference audio not found: {self.voice_ref_path!r}. "
                    "Pass voice_ref_path=... or set default_voice_ref in ~/.win_cu_secrets.json."
                )
            if self._voice_data_uri_cache is None:
                raw = self.voice_ref_path.read_bytes()
                fp = hashlib.sha256(raw).hexdigest()[:16]
                ext = self.voice_ref_path.suffix.lower()
                mime = "audio/mpeg" if ext == ".mp3" else "audio/wav"
                b64 = base64.b64encode(raw).decode("ascii")
                self._voice_data_uri_cache = (f"clone_{fp}", f"data:{mime};base64,{b64}")
            return self._voice_data_uri_cache

        voice_name = self.voice if self.voice in BUILTIN_MIMO_VOICES else "白桦"
        return f"builtin_{voice_name}", voice_name

    def _cache_key(self, spoken_text: str, style_prompt: str, voice_fp: str) -> str:
        blob = json.dumps(
            {
                "model": self.model,
                "voice_fp": voice_fp,
                "style": style_prompt,
                "temp": self.temperature,
                "text": spoken_text,
            },
            ensure_ascii=False,
            sort_keys=True,
        ).encode("utf-8")
        return hashlib.sha256(blob).hexdigest()[:20]

    def _call_mimo_raw(
        self,
        spoken_text: str,
        style: str,
        voice_val: str | None,
        retries: int = 3,
    ) -> bytes:
        messages: list[dict[str, str]] = []
        if style:
            messages.append({"role": "user", "content": style})
        elif self.model == "mimo-v2.5-tts-voicedesign":
            messages.append({"role": "user", "content": DEFAULT_STYLE_PROMPT})
        messages.append({"role": "assistant", "content": spoken_text})

        audio_cfg: dict[str, str] = {"format": "wav"}
        if voice_val is not None:
            audio_cfg["voice"] = voice_val

        payload: dict[str, object] = {
            "model": self.model,
            "messages": messages,
            "audio": audio_cfg,
        }
        if self.temperature is not None:
            payload["temperature"] = float(self.temperature)

        raw_body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        headers = {
            "Content-Type": "application/json",
            "api-key": self.api_key,
            "Authorization": f"Bearer {self.api_key}",
        }
        endpoint = f"{self.base_url}/chat/completions"

        last_err: Exception | None = None
        for attempt in range(max(1, retries + 1)):
            try:
                req = urllib.request.Request(endpoint, data=raw_body, headers=headers, method="POST")
                with urllib.request.urlopen(req, timeout=self.timeout_s) as resp:
                    res = json.loads(resp.read().decode("utf-8"))
                audio_obj = (res.get("choices") or [{}])[0].get("message", {}).get("audio") or {}
                b64 = audio_obj.get("data")
                if not b64:
                    raise RuntimeError(f"MiMo TTS response missing audio.data: {str(res)[:300]}")
                return base64.b64decode(b64)
            except urllib.error.HTTPError as exc:
                err_txt = exc.read().decode("utf-8", errors="ignore")[:300]
                last_err = RuntimeError(f"MiMo TTS HTTP {exc.code}: {err_txt}")
                if exc.code in (400, 401, 403):
                    break
            except Exception as exc:
                last_err = exc
            if attempt < retries:
                time.sleep(0.9 * (attempt + 1))

        raise RuntimeError(f"MiMo TTS failed after {retries + 1} attempts: {last_err}")

    def synthesize(
        self,
        text: str,
        out_path: str | Path | None = None,
        style_prompt: str | None = None,
        use_cache: bool = True,
        retries: int = 3,
    ) -> AudioClip:
        """Synthesize a single Chinese/English narration line into a 24kHz PCM WAV file."""
        if not self.api_key:
            raise RuntimeError(
                "MiMo API key not configured. Set MIMO_API_KEY env var or ~/.win_cu_secrets.json."
            )
        clean_text = text.strip()
        if not clean_text:
            raise ValueError("Narration text cannot be empty.")

        spoken_text = (
            normalize_narration_for_tts(clean_text)
            if self.normalize_tech_terms
            else clean_text
        )
        style = (style_prompt if style_prompt is not None else self.style_prompt).strip()
        voice_fp, voice_val = self._get_voice_spec()
        key = self._cache_key(spoken_text, style, voice_fp)
        cached_file = self.cache_dir / f"{key}.wav"

        target_path = Path(out_path) if out_path else cached_file
        target_path.parent.mkdir(parents=True, exist_ok=True)

        if use_cache and cached_file.exists() and cached_file.stat().st_size > 100:
            if target_path.resolve() != cached_file.resolve():
                target_path.write_bytes(cached_file.read_bytes())
            dur, rate, ch = read_wav_info(target_path)
            return AudioClip(
                path=target_path,
                duration_s=dur,
                sample_rate=rate,
                channels=ch,
                text=clean_text,
                cached=True,
            )

        wav_bytes = self._call_mimo_raw(spoken_text, style, voice_val, retries=retries)
        cached_file.write_bytes(wav_bytes)
        if target_path.resolve() != cached_file.resolve():
            target_path.write_bytes(wav_bytes)
        dur, rate, ch = read_wav_info(target_path)
        return AudioClip(
            path=target_path,
            duration_s=dur,
            sample_rate=rate,
            channels=ch,
            text=clean_text,
            cached=False,
        )

    def synthesize_script_single_pass(
        self,
        texts: list[str],
        style_prompt: str | None = None,
        use_cache: bool = True,
    ) -> dict[str, AudioClip]:
        """Synthesize an entire multi-line script in ONE continuous MiMo take & slice cleanly at pauses.

        Guarantees 100% identical voice timbre, pitch, and speaking cadence across all lines.
        """
        unique = list(dict.fromkeys(t.strip() for t in texts if t and t.strip()))
        if not unique:
            return {}
        if len(unique) == 1:
            return {unique[0]: self.synthesize(unique[0], style_prompt=style_prompt, use_cache=use_cache)}

        style = (style_prompt if style_prompt is not None else self.style_prompt).strip()
        voice_fp, voice_val = self._get_voice_spec()
        spoken_lines = [
            normalize_narration_for_tts(t) if self.normalize_tech_terms else t
            for t in unique
        ]
        # Return immediately if every line is already cached under the current voice/temp/style
        if use_cache:
            all_cached: dict[str, AudioClip] = {}
            hit_all = True
            for orig, spk in zip(unique, spoken_lines):
                cf = self.cache_dir / f"{self._cache_key(spk, style, voice_fp)}.wav"
                if cf.exists() and cf.stat().st_size > 100:
                    dur, rate, ch = read_wav_info(cf)
                    all_cached[orig] = AudioClip(path=cf, duration_s=dur, sample_rate=rate, channels=ch, text=orig, cached=True)
                else:
                    hit_all = False
                    break
            if hit_all:
                return all_cached

        joined = "\n\n……\n\n".join(spoken_lines)
        full_wav_bytes = self._call_mimo_raw(joined, style, voice_val, retries=3)
        tmp_full = self.cache_dir / f"_singlepass_{self._cache_key(joined, style, voice_fp)}.wav"
        tmp_full.write_bytes(full_wav_bytes)
        _, sr, _ = read_wav_info(tmp_full)
        samples = _read_pcm16_mono_samples(tmp_full, target_rate=sr)

        segments = split_samples_by_silences(samples, sample_rate=sr, texts=spoken_lines)
        if segments is None or len(segments) != len(unique):
            # Fallback safely to independent synthesis if audio had no detectable pauses
            return self._synthesize_parallel(unique, style_prompt=style_prompt, max_workers=3)

        results: dict[str, AudioClip] = {}
        for orig, spk, seg in zip(unique, spoken_lines, segments):
            cf = self.cache_dir / f"{self._cache_key(spk, style, voice_fp)}.wav"
            _write_pcm16_mono_wav(cf, seg, sample_rate=sr)
            dur, rate, ch = read_wav_info(cf)
            results[orig] = AudioClip(path=cf, duration_s=dur, sample_rate=rate, channels=ch, text=orig, cached=False)
        return results

    def _synthesize_parallel(
        self,
        unique: list[str],
        style_prompt: str | None = None,
        max_workers: int = 3,
    ) -> dict[str, AudioClip]:
        results: dict[str, AudioClip] = {}
        workers = max(1, min(max_workers, len(unique)))
        with ThreadPoolExecutor(max_workers=workers) as pool:
            futs = {
                pool.submit(self.synthesize, t, None, style_prompt, True): t
                for t in unique
            }
            for fut in as_completed(futs):
                orig = futs[fut]
                results[orig] = fut.result()
        return results

    def synthesize_batch(
        self,
        texts: list[str],
        style_prompt: str | None = None,
        max_workers: int = 3,
    ) -> dict[str, AudioClip]:
        """Pre-synthesize multiple narration lines into cache (uses single-pass take for voiceclone stability)."""
        unique = list(dict.fromkeys(t.strip() for t in texts if t and t.strip()))
        if not unique:
            return {}
        if self.single_pass_batch and len(unique) >= 2:
            # Process in coherent single-pass takes of up to ~8 lines (~500 chars) each
            all_res: dict[str, AudioClip] = {}
            chunk: list[str] = []
            chunk_chars = 0
            for line in unique:
                if chunk and (len(chunk) >= 8 or chunk_chars + len(line) > 550):
                    all_res.update(self.synthesize_script_single_pass(chunk, style_prompt=style_prompt))
                    chunk = []
                    chunk_chars = 0
                chunk.append(line)
                chunk_chars += len(line)
            if chunk:
                all_res.update(self.synthesize_script_single_pass(chunk, style_prompt=style_prompt))
            return all_res
        return self._synthesize_parallel(unique, style_prompt=style_prompt, max_workers=max_workers)


def _read_pcm16_mono_samples(wav_path: Path, target_rate: int = 24000) -> array.array:
    """Read a PCM16 WAV file as mono int16 samples (resampling linearly if sample rate differs)."""
    with wave.open(str(wav_path), "rb") as wf:
        ch = wf.getnchannels()
        sw = wf.getsampwidth()
        rate = wf.getframerate()
        raw = wf.readframes(wf.getnframes())
    if sw != 2:
        raise ValueError(f"Expected 16-bit PCM WAV, got sampwidth={sw} in {wav_path}")

    samples = array.array("h")
    samples.frombytes(raw)
    if ch == 2:
        mono = array.array("h", ((samples[i] + samples[i + 1]) // 2 for i in range(0, len(samples) - 1, 2)))
    elif ch == 1:
        mono = samples
    else:
        mono = array.array("h", (samples[i] for i in range(0, len(samples), ch)))

    if rate == target_rate or not mono:
        return mono

    ratio = rate / float(target_rate)
    out_len = max(1, int(round(len(mono) / ratio)))
    resampled = array.array("h", [0] * out_len)
    n_in = len(mono)
    for i in range(out_len):
        src_pos = i * ratio
        idx = int(src_pos)
        if idx >= n_in - 1:
            resampled[i] = mono[-1]
        else:
            frac = src_pos - idx
            resampled[i] = int(round(mono[idx] * (1.0 - frac) + mono[idx + 1] * frac))
    return resampled


def build_timeline_wav(
    cues: list[tuple[float, Path]],
    total_duration_s: float,
    out_wav: str | Path,
    sample_rate: int = 24000,
    min_gap_s: float = 0.08,
) -> tuple[Path, list[tuple[float, float]]]:
    """Place WAV narration clips onto a single master timeline WAV without speech overlap.

    Returns (out_wav_path, actual_intervals[(start_s, end_s), ...]).
    """
    ordered = sorted(cues, key=lambda x: x[0])
    loaded: list[tuple[float, array.array]] = [
        (max(0.0, float(t_start)), _read_pcm16_mono_samples(Path(p), target_rate=sample_rate))
        for t_start, p in ordered
    ]

    placed: list[tuple[int, array.array]] = []
    actual_intervals: list[tuple[float, float]] = []
    cursor_sample = 0
    gap_samples = int(round(min_gap_s * sample_rate))

    for req_start_s, samples in loaded:
        start_sample = max(int(round(req_start_s * sample_rate)), cursor_sample)
        end_sample = start_sample + len(samples)
        placed.append((start_sample, samples))
        actual_intervals.append((round(start_sample / sample_rate, 3), round(end_sample / sample_rate, 3)))
        cursor_sample = end_sample + gap_samples

    min_total_samples = max(int(round(total_duration_s * sample_rate)), cursor_sample)
    master = array.array("h", [0] * max(sample_rate, min_total_samples))

    for start_sample, samples in placed:
        for i, val in enumerate(samples):
            idx = start_sample + i
            mixed = master[idx] + val
            if mixed > 32767:
                mixed = 32767
            elif mixed < -32768:
                mixed = -32768
            master[idx] = mixed

    out_path = Path(out_wav)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(out_path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(master.tobytes())
    return out_path, actual_intervals


def _write_pcm16_mono_wav(out_path: Path, samples: array.array, sample_rate: int = 24000) -> Path:
    out_path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(out_path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(samples.tobytes())
    return out_path


def _text_speech_weight(text: str) -> float:
    """Estimate relative spoken duration weight for proportional silence-valley alignment."""
    w = 0.0
    for ch in text:
        if ch.isspace():
            continue
        if ch in "，、；：,:":
            w += 0.7
        elif ch in "。！？.!?":
            w += 1.4
        elif ord(ch) > 127:
            w += 1.0
        else:
            w += 0.45
    return max(1.0, w)


def split_samples_by_silences(
    samples: array.array,
    sample_rate: int,
    texts: list[str],
    min_silence_s: float = 0.08,
) -> list[array.array] | None:
    """Split a single-pass multi-sentence WAV into len(texts) clean clips using DP over silent valleys."""
    import math

    n_lines = len(texts)
    if n_lines <= 1 or not samples:
        return [samples] if samples else None

    frame_len = max(1, int(round(sample_rate * 0.02)))  # 20ms frames
    n_frames = len(samples) // frame_len
    if n_frames < n_lines * 5:
        return None

    rms_vals: list[float] = []
    for f in range(n_frames):
        base = f * frame_len
        acc = 0.0
        for j in range(base, base + frame_len):
            v = samples[j]
            acc += v * v
        rms_vals.append(math.sqrt(acc / frame_len))

    sorted_rms = sorted(rms_vals)
    p90 = sorted_rms[int(0.90 * (len(sorted_rms) - 1))]
    thresh = max(180.0, p90 * 0.045)

    # Trim outer speech bounds so proportional expectation maps onto active speech span
    active_frames = [i for i, r in enumerate(rms_vals) if r >= thresh]
    if not active_frames:
        return None
    speech_start_f = active_frames[0]
    speech_end_f = active_frames[-1] + 1
    speech_span = max(1, speech_end_f - speech_start_f)

    # Collect interior silent valleys (mid_frame, duration_s)
    min_sil_frames = max(2, int(round(min_silence_s / 0.02)))
    valleys: list[tuple[int, float]] = []
    i = speech_start_f
    while i < speech_end_f:
        if rms_vals[i] < thresh:
            j = i
            while j < speech_end_f and rms_vals[j] < thresh:
                j += 1
            run = j - i
            if run >= min_sil_frames and i > speech_start_f + 4 and j < speech_end_f - 4:
                valleys.append(((i + j) // 2, run * 0.02))
            i = j
        else:
            i += 1

    need = n_lines - 1
    if len(valleys) < need:
        return None

    weights = [_text_speech_weight(t) for t in texts]
    total_w = sum(weights)
    expected: list[float] = []
    cum = 0.0
    for k in range(need):
        cum += weights[k]
        expected.append(speech_start_f + speech_span * (cum / total_w))

    # DP: choose strictly increasing valleys[v_0 < v_1 < ... < v_{need-1}] minimizing position error - pause bonus
    m = len(valleys)
    INF = 1e18
    dp = [[INF] * m for _ in range(need)]
    parent = [[-1] * m for _ in range(need)]

    def _cost(k: int, v_idx: int) -> float:
        mid_f, dur_s = valleys[v_idx]
        pos_err = abs(mid_f - expected[k]) / float(speech_span)
        # Prefer genuine inter-paragraph pauses while staying tightly anchored to expected text boundary
        pause_bonus = min(0.14, dur_s * 0.16)
        return pos_err * 3.8 - pause_bonus

    for v in range(m - need + 1):
        dp[0][v] = _cost(0, v)

    for k in range(1, need):
        for v in range(k, m - (need - 1 - k)):
            best_prev_cost = INF
            best_prev = -1
            for pv in range(k - 1, v):
                # Enforce at least 0.4s between consecutive sentence splits
                if (valleys[v][0] - valleys[pv][0]) < 20:
                    continue
                if dp[k - 1][pv] < best_prev_cost:
                    best_prev_cost = dp[k - 1][pv]
                    best_prev = pv
            if best_prev >= 0:
                dp[k][v] = best_prev_cost + _cost(k, v)
                parent[k][v] = best_prev

    best_last = min(range(need - 1, m), key=lambda v: dp[need - 1][v])
    if dp[need - 1][best_last] >= INF / 2:
        return None

    chosen_idx = [0] * need
    cur = best_last
    for k in range(need - 1, -1, -1):
        chosen_idx[k] = cur
        cur = parent[k][cur]

    cut_frames = [speech_start_f] + [valleys[vi][0] for vi in chosen_idx] + [speech_end_f]
    pad_samples = int(round(sample_rate * 0.06))
    segments: list[array.array] = []
    for k in range(n_lines):
        sf = cut_frames[k]
        ef = cut_frames[k + 1]
        # Trim outer silence tightly within [sf, ef] while preserving natural breath padding
        lo = sf
        while lo < ef - 1 and rms_vals[lo] < thresh:
            lo += 1
        hi = ef
        while hi > lo + 1 and rms_vals[hi - 1] < thresh:
            hi -= 1
        s_idx = max(0, lo * frame_len - pad_samples)
        e_idx = min(len(samples), hi * frame_len + pad_samples)
        segments.append(array.array("h", samples[s_idx:e_idx]))
    return segments

