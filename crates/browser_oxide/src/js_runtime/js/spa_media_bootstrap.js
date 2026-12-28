// Modular Web Platform media/speech compatibility bootstrap.
// Runs right after spa_compat_bootstrap.js and before cleanup_bootstrap.js in
// both BrowserJsRuntime and V8 snapshot creation.
//
// Generic Web standards implemented here (zero site-specific hacks, zero
// enumerable window leaks, native-code toString masking on all APIs):
//   1. SpeechSynthesis EventTarget inheritance & writable onvoiceschanged.
//   2. Constructable AudioBuffer(options) (W3C Web Audio §1.8),
//      OfflineAudioContext options-dict overload, BaseAudioContext.decodeAudioData
//      resolving to a valid AudioBuffer, and 'complete' event dispatch with
//      event.renderedBuffer.
((globalThis) => {
    const _maskFn = typeof globalThis._maskFunction === "function"
        ? globalThis._maskFunction
        : (fn) => fn;

    // Install a non-constructable WebIDL prototype method with native masking.
    const _defMethod = (proto, name, fn, enumerable = true) => {
        Object.defineProperty(proto, name, {
            value: _maskFn(fn, name),
            writable: true,
            enumerable,
            configurable: true,
        });
    };

    // Install a WebIDL prototype getter/setter pair from an object literal.
    const _defAccessor = (proto, name, holder, enumerable = true) => {
        const d = Object.getOwnPropertyDescriptor(holder, name);
        const def = { enumerable, configurable: true };
        if (d.get) def.get = _maskFn(d.get, `get ${name}`);
        if (d.set) def.set = _maskFn(d.set, `set ${name}`);
        Object.defineProperty(proto, name, def);
    };

    // ------------------------------------------------------------------
    // 1. SpeechSynthesis EventTarget inheritance & writable onvoiceschanged
    // ------------------------------------------------------------------
    if (typeof globalThis.SpeechSynthesis === "function") {
        const ssProto = globalThis.SpeechSynthesis.prototype;
        if (typeof globalThis.EventTarget === "function" &&
            Object.getPrototypeOf(ssProto) === Object.prototype) {
            Object.setPrototypeOf(ssProto, globalThis.EventTarget.prototype);
        }
        const _ssHandlers = new WeakMap();
        const prev = Object.getOwnPropertyDescriptor(ssProto, "onvoiceschanged");
        _defAccessor(ssProto, "onvoiceschanged", {
            get onvoiceschanged() { return _ssHandlers.get(this) ?? null; },
            set onvoiceschanged(fn) { _ssHandlers.set(this, typeof fn === "function" ? fn : null); },
        }, prev ? prev.enumerable : false);
    }

    // ------------------------------------------------------------------
    // 2. Constructable AudioBuffer (W3C Web Audio §1.8) + prototype
    // ------------------------------------------------------------------
    const _abChannels = new WeakMap();
    const _abMeta = new WeakMap();

    const _existingAB = globalThis.AudioBuffer;
    const _AudioBufferProto = (_existingAB && _existingAB.prototype) || {};

    function AudioBuffer(options) {
        if (!new.target) {
            throw new TypeError("Failed to construct 'AudioBuffer': Please use the 'new' operator.");
        }
        if (!options || typeof options !== "object") {
            throw new TypeError("Failed to construct 'AudioBuffer': 1 argument required, but only 0 present.");
        }
        const length = Number(options.length) | 0;
        const sampleRate = Number(options.sampleRate);
        const numberOfChannels = options.numberOfChannels === undefined ? 1 : (Number(options.numberOfChannels) | 0);
        if (!(length > 0)) {
            throw new DOMException("Failed to construct 'AudioBuffer': The number of frames provided must be greater than 0.", "NotSupportedError");
        }
        if (!(numberOfChannels > 0) || numberOfChannels > 32) {
            throw new DOMException("Failed to construct 'AudioBuffer': The number of channels provided is outside the range [1, 32].", "NotSupportedError");
        }
        if (!Number.isFinite(sampleRate) || sampleRate < 3000 || sampleRate > 768000) {
            throw new DOMException("Failed to construct 'AudioBuffer': The sample rate provided is outside the range [3000, 768000].", "NotSupportedError");
        }
        const bufs = [];
        for (let i = 0; i < numberOfChannels; i++) bufs.push(new Float32Array(length));
        _abChannels.set(this, bufs);
        _abMeta.set(this, { length, sampleRate, numberOfChannels, duration: length / sampleRate });
    }

    AudioBuffer.prototype = _AudioBufferProto;
    Object.defineProperty(_AudioBufferProto, "constructor", {
        value: AudioBuffer,
        writable: true,
        configurable: true,
    });
    try {
        Object.defineProperty(_AudioBufferProto, Symbol.toStringTag, {
            value: "AudioBuffer",
            configurable: true,
        });
    } catch (_) {}
    _maskFn(AudioBuffer, "AudioBuffer");

    const abProtoApi = {
        get length() { const m = _abMeta.get(this); return m ? m.length : 0; },
        get sampleRate() { const m = _abMeta.get(this); return m ? m.sampleRate : 44100; },
        get numberOfChannels() { const m = _abMeta.get(this); return m ? m.numberOfChannels : 1; },
        get duration() { const m = _abMeta.get(this); return m ? m.duration : 0; },
        getChannelData(channel = 0) {
            const idx = channel | 0;
            const bufs = _abChannels.get(this);
            if (!bufs || idx < 0 || idx >= bufs.length) {
                throw new DOMException("Failed to execute 'getChannelData' on 'AudioBuffer': channel index out of range.", "IndexSizeError");
            }
            return bufs[idx];
        },
        copyFromChannel(destination, channelNumber, bufferOffset = 0) {
            const src = this.getChannelData(channelNumber | 0);
            const off = Math.max(0, bufferOffset | 0);
            const len = Math.min(destination.length, Math.max(0, src.length - off));
            for (let i = 0; i < len; i++) destination[i] = src[off + i];
        },
        copyToChannel(source, channelNumber, bufferOffset = 0) {
            const dst = this.getChannelData(channelNumber | 0);
            const off = Math.max(0, bufferOffset | 0);
            const len = Math.min(source.length, Math.max(0, dst.length - off));
            for (let i = 0; i < len; i++) dst[off + i] = source[i];
        },
    };
    for (const acc of ["length", "sampleRate", "numberOfChannels", "duration"]) {
        _defAccessor(_AudioBufferProto, acc, abProtoApi, false);
    }
    for (const name of ["getChannelData", "copyFromChannel", "copyToChannel"]) {
        _defMethod(_AudioBufferProto, name, abProtoApi[name]);
    }
    const prevABDesc = Object.getOwnPropertyDescriptor(globalThis, "AudioBuffer");
    Object.defineProperty(globalThis, "AudioBuffer", {
        value: AudioBuffer,
        writable: true,
        enumerable: prevABDesc ? prevABDesc.enumerable : false,
        configurable: true,
    });

    function _upgradeAudioBuffer(rawBuf, fallbackSr = 44100) {
        if (!rawBuf || typeof rawBuf !== "object") {
            return new AudioBuffer({ numberOfChannels: 1, length: 1, sampleRate: fallbackSr || 44100 });
        }
        const numberOfChannels = Math.max(1, (rawBuf.numberOfChannels | 0) || 1);
        const length = Math.max(1, (rawBuf.length | 0) || 1);
        const rawSr = Number(rawBuf.sampleRate);
        const sampleRate = Number.isFinite(rawSr) && rawSr > 0 ? rawSr : (fallbackSr || 44100);
        const origGet = rawBuf.getChannelData;
        const bufs = [];
        for (let i = 0; i < numberOfChannels; i++) {
            let ch = null;
            if (typeof origGet === "function") {
                try {
                    const got = origGet.call(rawBuf, i);
                    if (got instanceof Float32Array) ch = got;
                } catch (_) {}
            }
            bufs.push(ch || new Float32Array(length));
        }
        const inst = Object.create(_AudioBufferProto);
        _abChannels.set(inst, bufs);
        _abMeta.set(inst, { length, sampleRate, numberOfChannels, duration: length / sampleRate });
        return inst;
    }

    // ------------------------------------------------------------------
    // 3. OfflineAudioContext, AudioContext, & BaseAudioContext enhancements
    // ------------------------------------------------------------------
    const _OrigOAC = globalThis.OfflineAudioContext;
    if (typeof _OrigOAC === "function") {
        const oacProto = _OrigOAC.prototype;
        const origStartRendering = oacProto.startRendering;
        const _oacOnComplete = new WeakMap();
        const oacEvProto = globalThis.OfflineAudioCompletionEvent && globalThis.OfflineAudioCompletionEvent.prototype;
        if (oacEvProto && typeof globalThis.Event === "function" &&
            Object.getPrototypeOf(oacEvProto) === Object.prototype) {
            Object.setPrototypeOf(oacEvProto, globalThis.Event.prototype);
        }

        function OfflineAudioContext(channelsOrOpts, length, sampleRate) {
            if (!new.target) {
                throw new TypeError("Failed to construct 'OfflineAudioContext': Please use the 'new' operator.");
            }
            let ch = channelsOrOpts, len = length, sr = sampleRate;
            if (channelsOrOpts && typeof channelsOrOpts === "object") {
                ch = channelsOrOpts.numberOfChannels ?? 1;
                len = channelsOrOpts.length;
                sr = channelsOrOpts.sampleRate;
            }
            const inst = Reflect.construct(_OrigOAC, [ch, len, sr], new.target);
            if (!Number.isFinite(inst.sampleRate) || inst.sampleRate <= 0) inst.sampleRate = 44100;
            return inst;
        }
        Object.setPrototypeOf(OfflineAudioContext, Object.getPrototypeOf(_OrigOAC));
        OfflineAudioContext.prototype = oacProto;
        Object.defineProperty(oacProto, "constructor", {
            value: OfflineAudioContext,
            writable: true,
            configurable: true,
        });
        _maskFn(OfflineAudioContext, "OfflineAudioContext");

        const oacApi = {
            get length() { return this._length || 0; },
            get oncomplete() { return _oacOnComplete.get(this) ?? null; },
            set oncomplete(fn) { _oacOnComplete.set(this, typeof fn === "function" ? fn : null); },
            startRendering() {
                const self = this;
                return origStartRendering.call(self).then((rawBuf) => {
                    const buf = _upgradeAudioBuffer(rawBuf, self.sampleRate);
                    try { self.state = "closed"; } catch (_) {}
                    try {
                        const ev = new Event("complete");
                        Object.defineProperty(ev, "renderedBuffer", { value: buf, enumerable: true, configurable: true });
                        if (oacEvProto) Object.setPrototypeOf(ev, oacEvProto);
                        if (typeof self.dispatchEvent === "function") self.dispatchEvent(ev);
                    } catch (_) {}
                    return buf;
                });
            },
        };
        if (!Object.getOwnPropertyDescriptor(oacProto, "length")) _defAccessor(oacProto, "length", oacApi, false);
        _defAccessor(oacProto, "oncomplete", oacApi, false);
        _defMethod(oacProto, "startRendering", oacApi.startRendering);

        const prevOac = Object.getOwnPropertyDescriptor(globalThis, "OfflineAudioContext");
        Object.defineProperty(globalThis, "OfflineAudioContext", {
            value: OfflineAudioContext,
            writable: true,
            enumerable: prevOac ? prevOac.enumerable : false,
            configurable: true,
        });
        if ("webkitOfflineAudioContext" in globalThis) {
            Object.defineProperty(globalThis, "webkitOfflineAudioContext", {
                value: OfflineAudioContext,
                writable: true,
                enumerable: false,
                configurable: true,
            });
        }
    }

    const _OrigAC = globalThis.AudioContext;
    if (typeof _OrigAC === "function") {
        const acProto = _OrigAC.prototype;
        function AudioContext(options) {
            if (!new.target) {
                throw new TypeError("Failed to construct 'AudioContext': Please use the 'new' operator.");
            }
            const inst = Reflect.construct(_OrigAC, [], new.target);
            if (options && typeof options === "object" && Number.isFinite(Number(options.sampleRate)) && Number(options.sampleRate) > 0) {
                inst.sampleRate = Number(options.sampleRate);
            }
            return inst;
        }
        Object.setPrototypeOf(AudioContext, Object.getPrototypeOf(_OrigAC));
        AudioContext.prototype = acProto;
        Object.defineProperty(acProto, "constructor", {
            value: AudioContext,
            writable: true,
            configurable: true,
        });
        _maskFn(AudioContext, "AudioContext");
        const prevAc = Object.getOwnPropertyDescriptor(globalThis, "AudioContext");
        Object.defineProperty(globalThis, "AudioContext", {
            value: AudioContext,
            writable: true,
            enumerable: prevAc ? prevAc.enumerable : false,
            configurable: true,
        });
        if (globalThis.webkitAudioContext === _OrigAC) {
            Object.defineProperty(globalThis, "webkitAudioContext", {
                value: AudioContext,
                writable: true,
                enumerable: false,
                configurable: true,
            });
        }
    }

    if (typeof globalThis.BaseAudioContext === "function") {
        const bacProto = globalThis.BaseAudioContext.prototype;
        const origCreateBuffer = bacProto.createBuffer;
        if (typeof origCreateBuffer === "function") {
            _defMethod(bacProto, "createBuffer", ({
                createBuffer(channels, length, sampleRate) {
                    const sr = Number.isFinite(Number(sampleRate)) && Number(sampleRate) > 0
                        ? Number(sampleRate)
                        : (this.sampleRate || 44100);
                    return _upgradeAudioBuffer(origCreateBuffer.call(this, channels, length, sr), sr);
                },
            }).createBuffer);
        }
        _defMethod(bacProto, "decodeAudioData", ({
            decodeAudioData(_audioData, successCallback, _errorCallback) {
                const buf = new AudioBuffer({
                    numberOfChannels: 1,
                    length: 1,
                    sampleRate: (this && Number.isFinite(this.sampleRate) && this.sampleRate > 0) ? this.sampleRate : 44100,
                });
                const p = Promise.resolve(buf);
                if (typeof successCallback === "function") {
                    p.then((b) => { try { successCallback(b); } catch (_) {} });
                }
                return p;
            },
        }).decodeAudioData);
    }
})(globalThis);
