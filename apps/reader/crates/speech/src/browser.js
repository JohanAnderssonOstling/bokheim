// Speech stays in the browser; no model, audio download, or application TTS server.
let activeSpeech = null;

function environment() {
    const host = globalThis.window;
    try {
        const synth = host?.speechSynthesis;
        if (typeof host?.SpeechSynthesisUtterance !== "function" ||
            !["getVoices", "speak", "cancel", "pause", "resume"].every(name => typeof synth?.[name] === "function")) return null;
        return { synth, Utterance: host.SpeechSynthesisUtterance };
    } catch { return null; }
}

function voices() {
    try { return (environment()?.synth.getVoices() ?? []).filter(voice => voice.localService === true && typeof voice.name === "string" && voice.name.trim() && typeof voice.lang === "string" && voice.lang.trim()); }
    catch { return []; }
}

export function available() { return voices().length > 0; }

function normalizeLanguage(language) {
    const normalized = language.trim().replaceAll("_", "-");
    try { return Intl.getCanonicalLocales(normalized)[0].toLowerCase(); }
    catch { return normalized.toLowerCase(); }
}

function baseLanguage(language) {
    return normalizeLanguage(language).split("-")[0];
}

function voiceId(voice) { return JSON.stringify([voice.voiceURI ?? "", voice.name, voice.lang]); }

export function deviceVoices() {
    return JSON.stringify(voices().map(voice => ({ id: voiceId(voice), name: voice.name, language: voice.lang })));
}

function selectVoice(languages, selected = null) {
    const choices = voices();
    const declared = languages.filter(language => language.trim() && !["und", "mul", "zxx"].includes(normalizeLanguage(language)));
    if (selected !== null) {
        const voice = choices.find(voice => voiceId(voice) === selected);
        return voice && (!declared.length || declared.some(language => baseLanguage(language) === baseLanguage(voice.lang))) ? voice : null;
    }
    for (const language of declared) {
        const normalized = normalizeLanguage(language);
        const exact = choices.find(voice => normalizeLanguage(voice.lang) === normalized);
        if (exact) return exact;
        const match = choices.find(voice => baseLanguage(voice.lang) === baseLanguage(language));
        if (match) return match;
    }
    return declared.length ? null : choices.find(voice => voice.default) ?? choices[0] ?? null;
}

export function supportsLanguages(languages) { return selectVoice(JSON.parse(languages)) !== null; }

export class BrowserVoices {
    constructor(changed) {
        this.synth = environment()?.synth;
        this.changed = changed;
        this.synth?.addEventListener("voiceschanged", this.changed);
    }
    dispose() {
        this.synth?.removeEventListener("voiceschanged", this.changed);
        this.changed = null;
    }
}

export class BrowserSpeech {
    constructor(event) {
        if (!available()) throw new Error("Browser speech is unavailable.");
        Object.assign(this, environment());
        this.event = event;
        this.generation = 0;
        this.rate = 1;
        this.gain = 1;
        this.gap = 0;
        this.sentenceScale = 1;
        this.languages = [];
        this.selectedVoice = null;
        this.end = Infinity;
        this.running = false;
        this.paused = false;
    }

    setGain(gain) {
        this.gain = gain;
        if (this.utterance) this.utterance.volume = gain;
    }

    emit(kind, extra = {}) {
        this.event?.({ kind, generation: this.generation, ...extra });
    }

    invalidate(advanceGeneration = true) {
        if (advanceGeneration) this.generation += 1;
        clearTimeout(this.timer);
        this.timer = null;
        this.waiting = null;
        this.ready = null;
        if (this.utterance) {
            this.utterance.onstart = this.utterance.onend = this.utterance.onerror = null;
            this.utterance = null;
        }
        if (this.isCurrent()) this.synth.cancel();
        return this.generation;
    }

    readItems(count, index, cursor) {
        if (activeSpeech && activeSpeech !== this) {
            activeSpeech.cancel();
            activeSpeech.emit("stopped");
        }
        activeSpeech = this;
        this.invalidate();
        this.count = count;
        this.index = index;
        this.cursor = cursor;
        this.end = Infinity;
        this.running = true;
        this.paused = false;
        this.opening = true;
        this.synth.resume();
        this.pump();
        return this.generation;
    }

    pump() {
        if (!this.isCurrent() || !this.running || this.paused || this.utterance || this.waiting || this.timer !== null) return;
        if (this.index >= Math.min(this.count, this.end)) return this.finish();
        this.waiting = { index: this.index, cursor: this.cursor };
        this.emit("requested", { index: this.index, cursor: this.cursor, max_chars: this.opening ? 120 : 400 });
    }

    provideChunk(generation, index, cursor, chunk) {
        if (!this.isCurrent() || generation !== this.generation || this.waiting?.index !== index || this.waiting.cursor !== cursor) return;
        this.waiting = null;
        const parsed = JSON.parse(chunk);
        if (!parsed) {
            this.index += 1;
            this.cursor = 0;
            this.pump();
            return;
        }
        this.ready = parsed;
        if (!this.paused) this.speak(parsed);
    }

    speak(chunk) {
        this.ready = null;
        if (this.index >= Math.min(this.count, this.end)) return this.finish();
        if (!chunk.text.trim()) { this.advance(chunk); return; }
        const voice = selectVoice(this.languages, this.selectedVoice);
        if (!voice) return this.fail("No matching installed local voice is available. Choose another local voice.", "voice_unavailable");
        const generation = this.generation;
        const utterance = new this.Utterance(chunk.text);
        this.utterance = utterance; // Keep it alive until end/cancel.
        utterance.voice = voice;
        utterance.lang = voice.lang;
        utterance.rate = this.rate;
        utterance.volume = this.gain;
        const current = () => this.isCurrent() && this.generation === generation && this.utterance === utterance;
        utterance.onstart = () => {
            if (current()) this.emit("started", { index: this.index, marker: chunk.marker ?? 0 });
        };
        utterance.onend = () => {
            if (!current()) return;
            this.utterance = null;
            this.advance(chunk);
        };
        utterance.onerror = event => {
            if (current()) this.fail(`Browser speech failed (${event.error || "unknown error"}). Try starting read aloud again.`, event.error === "not-allowed" ? "blocked" : "synthesis");
        };
        try { this.synth.speak(utterance); }
        catch { this.fail("Browser speech could not start. Try starting read aloud again."); }
    }

    advance(chunk) {
        this.opening = false;
        if (chunk.next_cursor == null) {
            this.index += 1;
            this.cursor = 0;
        } else {
            this.cursor = chunk.next_cursor;
        }
        const delay = ((chunk.next_cursor == null ? this.gap : 0) + Math.max(0, this.sentenceScale - 1) * 0.2) * 1000 / this.rate;
        if (delay > 0 && !this.paused) {
            this.timer = setTimeout(() => { this.timer = null; this.pump(); }, delay);
        } else this.pump();
    }

    finish() {
        this.running = false;
        this.emit("finished");
    }
    fail(message, failure = "synthesis") {
        this.invalidate(false);
        this.running = false;
        this.emit("failed", { failure, message });
    }
    isCurrent() { return activeSpeech === this; }
    cancel() {
        this.invalidate();
        this.running = false;
        return this.generation;
    }
    stop() {
        this.cancel();
        if (this.isCurrent()) activeSpeech = null;
    }
    skipTo(index) {
        if (!this.isCurrent()) return this.generation;
        this.invalidate();
        this.index = index;
        this.cursor = 0;
        this.running = true;
        this.opening = true;
        this.pump();
        return this.generation;
    }
    setEndFragment(end) {
        this.end = end ?? Infinity;
        return this.generation;
    }
    configure(settings) {
        const { rate, pauses, languages, voice } = JSON.parse(settings);
        const device_voice = voice.device_voice;
        if (voice.voice !== "Device" || !selectVoice(languages, device_voice)) throw new Error("The selected local voice is unavailable for this book’s language.");
        const nextRate = Math.max(0.5, Math.min(3, rate));
        const changed = this.rate !== nextRate || this.sentenceScale !== pauses.sentence_scale || this.gap !== pauses.passage_gap
            || this.selectedVoice !== device_voice || JSON.stringify(this.languages) !== JSON.stringify(languages);
        this.rate = nextRate;
        this.sentenceScale = pauses.sentence_scale;
        this.gap = pauses.passage_gap;
        this.languages = languages;
        this.selectedVoice = device_voice;
        if (changed && this.isCurrent() && this.running) this.restart();
    }
    restart() {
        this.invalidate();
        this.pump();
    }
    pause() {
        if (!this.isCurrent()) return;
        this.paused = true;
        clearTimeout(this.timer);
        this.timer = null;
        this.synth.pause();
    }
    resume() {
        if (!this.isCurrent()) return;
        this.paused = false;
        this.synth.resume();
        if (this.ready) this.speak(this.ready);
        else this.pump();
    }
    dispose() {
        this.stop();
        this.event = null;
    }
}
