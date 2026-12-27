# Hale Story Teller TTS engine - the proven KPipeline as a resident HTTP server.
# Written by the app's provisioning step into <data_root>/engine/tts/server.py.
# POST /tts {text, voice, speed} -> {"wav_b64", "duration", "words"}
# words = real Kokoro token timestamps mapped to char offsets in the request text.
# Audio is one continuous WAV per request (KPipeline chunking) - smooth, not choppy.
import base64
import io
import json
import os
import re
import sys
import threading
import time as _time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

_HALE_DATA = os.environ.get("HALE_DATA_ROOT")
if _HALE_DATA:
    os.environ.setdefault("HF_HOME", os.path.join(_HALE_DATA, "engine", "hf"))
    os.environ.setdefault("SUPERTONIC_CACHE_DIR", os.path.join(_HALE_DATA, "engine", "supertonic"))

IDLE_TIMEOUT = float(os.environ.get("HALE_TTS_IDLE_TIMEOUT", "1800"))
PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 8815
RATE = 24000
CB_PROMPT = os.path.join(_HALE_DATA or ".", "engine", "f5", "ref_reporter.mp3") if _HALE_DATA else None

import soundfile as sf  # noqa: E402

lock = threading.Lock()
last_request = _time.time()
pipelines = {}
supertonic_tts = None
supertonic_styles = {}
chatterbox = None
f5_tts = None

F5_REFS = {
    "f5_id_f": ("ref_reporter.mp3", "dikatakan ternyata cek 3 miliar yang diberikan untuk mahar pernikahan ini adalah palsu."),
    "f5_id_m": ("ref_prabowo.mp3", "Selamat pagi, salam sejahtera bagi kita sekalian."),
}
# Chatterbox needs a reference clip: reuse F5's clean female sample as the default voice prompt.


def _is_supertonic(voice: str) -> bool:
    """Supertonic preset voices are F1-F5 / M1-M5; everything else is Kokoro."""
    return bool(re.fullmatch(r"[FM][1-5]", voice or ""))


def get_chatterbox():
    """Chatterbox TTS Indonesian finetune (2.1 GB t3 + 1 GB s3gen, runs on CUDA)."""
    global chatterbox
    if chatterbox is None:
        import torch
        from chatterbox.tts import ChatterboxTTS

        device = "cuda" if torch.cuda.is_available() else "cpu"
        chatterbox = ChatterboxTTS.from_local(os.path.join(_HALE_DATA, "engine", "chatterbox"), device=device)
    return chatterbox


def get_f5():
    """F5-TTS Indonesian finetune V2 (1.35 GB, zero-shot voice cloning)."""
    global f5_tts
    if f5_tts is None:
        import torch
        from f5_tts.api import F5TTS

        base = os.path.join(_HALE_DATA, "engine", "f5")
        device = "cuda" if torch.cuda.is_available() else "cpu"
        f5_tts = F5TTS(
            model="F5TTS_v1_Base",
            ckpt_file=os.path.join(base, "f5_tts_indo_v2.pt"),
            vocab_file=os.path.join(base, "vocab.txt"),
            device=device,
        )
    return f5_tts


def get_pipeline(lang: str):
    from kokoro import KPipeline

    if lang not in pipelines:
        pipelines[lang] = KPipeline(lang_code=lang, repo_id="hexgrad/Kokoro-82M")
    return pipelines[lang]


def get_supertonic():
    global supertonic_tts
    if supertonic_tts is None:
        from supertonic import TTS

        supertonic_tts = TTS(auto_download=True)
    return supertonic_tts


def supertonic_style(tts, voice: str):
    if voice not in supertonic_styles:
        supertonic_styles[voice] = tts.get_voice_style(voice_name=voice)
    return supertonic_styles[voice]


def interpolate_word_index(text, duration):
    """Derive word timings from word length shares (fallback when alignment fails)."""
    spans = [(m.start(), m.end(), m.group(0)) for m in re.finditer(r"[^\s]+", text)]
    total = sum(len(tok) for _, _, tok in spans) or 1
    words = []
    clock = 0.0
    for cs, ce, tok in spans:
        share = duration * len(tok) / total
        words.append([round(clock, 3), round(clock + share, 3), cs, ce])
        clock += share
    return words, group_sentences(words, text)


_fa = None
_fa_failed = False


def get_aligner():
    """MMS_FA CTC forced aligner (torchaudio bundle, 1.18 GB checkpoint cached)."""
    global _fa
    if _fa is None:
        from torchaudio.pipelines import MMS_FA as bundle

        model = bundle.get_model()
        model.eval()
        _fa = (model, bundle.get_tokenizer(), bundle.get_aligner(), bundle.sample_rate)
    return _fa


def align_word_index(audio, rate, text):
    """Forced alignment: real per-word timestamps for engines that give none.

    Char-length interpolation drifted 499 ms on a 24 s sample; alignment is 60 ms.
    """
    import numpy as np
    import torch
    import torchaudio

    model, tokenizer, aligner, fa_sr = get_aligner()
    wav = torch.from_numpy(np.asarray(audio, dtype="float32").reshape(-1))
    if rate != fa_sr:
        wav = torchaudio.functional.resample(wav, rate, fa_sr)

    spans = [(m.start(), m.end(), m.group(0)) for m in re.finditer(r"[^\s]+", text)]
    clean = [(re.sub(r"[^a-z']", "", t.lower()), cs, ce) for cs, ce, t in spans]
    keep = [(c, cs, ce) for c, cs, ce in clean if c]

    words = [[0.0, 0.0, cs, ce] for _, cs, ce in spans]
    if not keep:
        return words, group_sentences(words, text)

    with torch.inference_mode():
        emission, _ = model(wav.unsqueeze(0))
    spans_out = aligner(emission[0], tokenizer([c for c, _, _ in keep]))
    frame_dur = (len(wav) / fa_sr) / emission.shape[1]

    # keep[] maps back to spans[] positionally minus the dropped tokens
    ki = 0
    for i, (c, cs, ce) in enumerate(clean):
        if not c:
            continue
        sp = spans_out[ki]
        ki += 1
        if sp:
            words[i] = [round(sp[0].start * frame_dur, 3), round(sp[-1].end * frame_dur, 3), cs, ce]

    # tokens the aligner skipped (numbers, symbols) borrow their neighbour's edge
    for i, w in enumerate(words):
        if w[1] <= w[0]:
            prev_end = words[i - 1][1] if i else 0.0
            next_start = words[i + 1][0] if i + 1 < len(words) else prev_end
            end = next_start if next_start > prev_end else prev_end
            words[i] = [round(prev_end, 3), round(end, 3), w[2], w[3]]

    return words, group_sentences(words, text)


def word_times(audio, rate, text, duration):
    """Best available word timings: alignment first, interpolation last."""
    global _fa_failed
    if not _fa_failed:
        try:
            return align_word_index(audio, rate, text)
        except Exception as e:
            _fa_failed = True
            print(f"forced alignment unavailable ({type(e).__name__}: {e}); "
                  f"falling back to char-length interpolation - word times will drift",
                  flush=True)
    return interpolate_word_index(text, duration)


def build_word_index(results, text):
    """Map Result.tokens word timestamps onto char offsets in `text`.

    Chunk-local timestamps get every prior chunk's duration added. Tokens that
    cannot be located are skipped (best-effort, playback never depends on it).
    Returns (words, sentences): words = per-word [start, end, char_start, char_end];
    sentences = per-sentence units built by grouping words on [.!?] boundaries -
    computed here (server side) so the app never has to guess grouping.
    """
    words = []
    cursor = 0
    base = 0.0
    for r in results:
        g = r.graphemes or ""
        cstart = text.find(g, cursor) if g else cursor
        if cstart < 0:
            cstart = cursor
        wcur = cstart
        for t in (r.tokens or []):
            tok = t.text
            if not tok or tok.isspace() or not any(c.isalnum() for c in tok):
                continue
            p = text.find(tok, wcur)
            if p < 0:
                continue
            words.append([round(base + float(t.start_ts), 3), round(base + float(t.end_ts), 3), p, p + len(tok)])
            wcur = p + len(tok)
        cursor = cstart + len(g)
        base += len(r.audio) / RATE

    return words, group_sentences(words, text)


def group_sentences(words, text):
    sentences = []
    group = None
    for w in words:
        if group is None:
            group = [w[0], w[1], w[2], w[3]]
        else:
            group[1] = w[1]
            group[3] = w[3]
        # forced-aligned words keep their punctuation inside char_end while the
        # Kokoro path ends before it - check both, or a whole page becomes 1 sentence
        tail = text[w[2]:w[3]] + text[w[3]:w[3] + 3]
        if re.search(r"[.!?]", tail) or w[3] >= len(text.rstrip()):
            sentences.append([group[0], group[1], group[2], group[3]])
            group = None
    if group is not None:
        sentences.append([group[0], group[1], group[2], group[3]])
    return sentences


def watchdog():
    while True:
        _time.sleep(30)
        if _time.time() - last_request > IDLE_TIMEOUT:
            print(f"idle {IDLE_TIMEOUT}s -> exiting, VRAM freed", flush=True)
            os._exit(0)


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def _json(self, code, obj):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/health":
            self._json(200, {"status": "ok", "langs": sorted(pipelines) or None})
        else:
            self._json(404, {"error": "not found"})

    def do_POST(self):
        if self.path != "/tts":
            return self._json(404, {"error": "not found"})
        global last_request
        try:
            length = int(self.headers.get("Content-Length", 0))
            body = json.loads(self.rfile.read(length) or b"{}")
        except Exception:
            return self._json(400, {"error": "bad json"})
        text = str(body.get("text", "")).strip()
        voice = str(body.get("voice") or "af_heart")
        try:
            speed = float(body.get("speed", 1.0) or 1.0)
        except (TypeError, ValueError):
            speed = 1.0
        if not text:
            return self._json(400, {"error": "empty text"})
        last_request = _time.time()
        try:
            with lock:
                if _is_supertonic(voice):
                    tts = get_supertonic()
                    wav, dur = tts.synthesize(
                        text,
                        voice_style=supertonic_style(tts, voice),
                        lang="id",
                        speed=speed,
                    )
                    audio = wav[0]
                    rate = tts.sample_rate
                    words, sentences = word_times(audio, rate, text, float(dur[0]))
                elif voice == "cb_id":
                    import torch

                    cb = get_chatterbox()
                    wav = cb.generate(text, audio_prompt_path=CB_PROMPT)
                    audio = wav.squeeze().cpu().numpy() if torch.is_tensor(wav) else wav
                    rate = cb.sr
                    words, sentences = word_times(audio, rate, text, len(audio) / rate)
                elif voice in F5_REFS:
                    ref_file, ref_text = F5_REFS[voice]
                    f5 = get_f5()
                    out = os.path.join(_HALE_DATA, "engine", "f5", f"_last_{voice}.wav")
                    f5.infer(
                        ref_file=os.path.join(_HALE_DATA, "engine", "f5", ref_file),
                        ref_text=ref_text,
                        gen_text=text,
                        file_wave=out,
                        nfe_step=32,
                        speed=speed,
                    )
                    audio, rate = sf.read(out, dtype="float32")
                    words, sentences = word_times(audio, rate, text, len(audio) / rate)
                else:
                    import torch

                    lang = "b" if voice.startswith("b") else "a"
                    results = list(get_pipeline(lang)(text, voice=voice, speed=speed))
                    words, sentences = build_word_index(results, text)
                    audio = torch.cat([r.audio for r in results]).numpy() if results else None
                    rate = RATE
        except Exception as e:
            return self._json(500, {"error": f"synthesis failed: {type(e).__name__}: {e}"})
        if audio is None or len(audio) == 0:
            return self._json(500, {"error": "no audio produced"})
        buf = io.BytesIO()
        sf.write(buf, audio, rate, format="WAV")
        self._json(200, {
            "wav_b64": base64.b64encode(buf.getvalue()).decode(),
            "sample_rate": rate,
            "duration": round(len(audio) / rate, 3),
            "words": words,
            "sentences": sentences,
        })


if __name__ == "__main__":
    threading.Thread(target=watchdog, daemon=True).start()
    print(f"Hale TTS server ready: http://127.0.0.1:{PORT}/tts (idle self-exit {IDLE_TIMEOUT:.0f}s)",
          flush=True)
    ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
