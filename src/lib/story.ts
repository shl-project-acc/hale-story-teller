// Shared UI constants and small helpers. No mock data: everything comes from the IPC API.
export const VOICES = [
  "af_heart",
  "af_alloy",
  "af_aoede",
  "af_bella",
  "af_jessica",
  "af_kore",
  "af_nicole",
  "af_nova",
  "af_river",
  "af_sarah",
  "af_sky",
  "am_adam",
  "am_echo",
  "am_eric",
  "am_fenrir",
  "am_liam",
  "am_michael",
  "am_onyx",
  "am_puck",
  "am_santa",
  "bf_alice",
  "bf_emma",
  "bf_isabella",
  "bf_lily",
  "bm_daniel",
  "bm_fable",
  "bm_george",
  "bm_lewis",
  "F1",
  "F2",
  "F3",
  "F4",
  "F5",
  "M1",
  "M2",
  "M3",
  "M4",
  "M5",
  "cb_id",
  "f5_id_f",
  "f5_id_m",
] as const;

/** Human labels for the voices that are not Kokoro codes. */
export const VOICE_LABELS: Record<string, string> = {
  cb_id: "Chatterbox ID",
  f5_id_f: "F5-TTS ID (F)",
  f5_id_m: "F5-TTS ID (M)",
};

/** Which engine serves a voice key. */
export function voiceEngine(voice: string): "kokoro" | "supertonic" | "chatterbox" | "f5" {
  if (/^[FM][1-5]$/.test(voice)) return "supertonic";
  if (voice === "cb_id") return "chatterbox";
  if (voice.startsWith("f5_id")) return "f5";
  return "kokoro";
}

/** TTS model managers shown in Settings, in engine order. */
export const MODELS = [
  {
    id: "kokoro",
    name: "Kokoro 82M",
    detail: "English-first, real word timings, 24 kHz",
    size: "365 MB",
    voices: "af_*, am_*, bf_*, bm_*",
  },
  {
    id: "supertonic",
    name: "Supertonic 3",
    detail: "31 languages (Indonesian via lang=id), ONNX CPU, 44.1 kHz",
    size: "385 MB",
    voices: "F1-F5, M1-M5",
  },
  {
    id: "chatterbox",
    name: "Chatterbox Indonesian",
    detail: "Fine-tune Bahasa Indonesia, voice cloning via audio prompt, CUDA",
    size: "3.0 GB",
    voices: "cb_id",
  },
  {
    id: "f5",
    name: "F5-TTS Indonesian V2",
    detail: "Zero-shot cloning, 131 h Indonesian data, CUDA",
    size: "1.7 GB",
    voices: "f5_id_f, f5_id_m",
  },
] as const;

export const DEFAULT_SETTINGS = {
  voice: "F1",
  speed: 1,
  readerFontSize: 17.5,
  readerFontFamily: "georgia",
  readerLineHeight: 1.9,
  readerLetterSpacing: 0,
  readerHighlight: "word",
};

/** Karaoke highlight granularity options. */
export const HIGHLIGHT_MODES = ["word", "sentence"] as const;

/** Reading typefaces available in Settings (system stacks only - offline-first). */
export const READER_FONTS: Record<string, { label: string; group: "Serif" | "Sans"; stack: string }> = {
  georgia: { label: "Georgia", group: "Serif", stack: "Georgia, 'Times New Roman', serif" },
  cambria: { label: "Cambria", group: "Serif", stack: "Cambria, Constantia, Georgia, serif" },
  palatino: { label: "Palatino", group: "Serif", stack: "'Palatino Linotype', 'Book Antiqua', Palatino, serif" },
  garamond: { label: "Garamond", group: "Serif", stack: "Garamond, 'EB Garamond', Georgia, serif" },
  times: { label: "Times New Roman", group: "Serif", stack: "'Times New Roman', Times, serif" },
  sitka: { label: "Sitka Text", group: "Serif", stack: "'Sitka Text', Sitka, Georgia, serif" },
  segoe: { label: "Segoe UI", group: "Sans", stack: "'Segoe UI', system-ui, sans-serif" },
  verdana: { label: "Verdana", group: "Sans", stack: "Verdana, Tahoma, sans-serif" },
  candara: { label: "Candara", group: "Sans", stack: "Candara, Corbel, sans-serif" },
  corbel: { label: "Corbel", group: "Sans", stack: "Corbel, Candara, sans-serif" },
};

export function fmtTime(s: number): string {
  s = Math.max(0, Math.floor(s));
  const m = Math.floor(s / 60);
  return `${m}:${String(s % 60).padStart(2, "0")}`;
}

/** Binary search the unit playing at time t (seconds); -1 when none. */
export function activeUnit(units: { start: number; end: number }[], t: number): number {
  let lo = 0;
  let hi = units.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (t < units[mid].start) hi = mid;
    else if (t >= units[mid].end) lo = mid + 1;
    else return mid;
  }
  return -1;
}
