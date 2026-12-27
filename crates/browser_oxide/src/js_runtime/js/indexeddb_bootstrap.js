// Canonical in-memory IndexedDB implementation + non-enumerable snapshot
// persistence hooks (`__exportIndexedDB` / `__importIndexedDB`).
//
// Shared across page realms, workers, and V8 startup snapshots so IndexedDB
// lives in one cohesive module (instead of being duplicated across
// `shared_apis_bootstrap.js` and `window_bootstrap.js`).
((globalThis) => {
    if (globalThis.indexedDB && globalThis.indexedDB._browserOxideReal) {
        return;
    }

    const _maskAsNative = globalThis._maskAsNative || ((...args) => {
        for (const item of args) {
            if (typeof item === "function") {
                try {
                    Object.defineProperty(item, "toString", {
                        value: function toString() {
                            return `function ${item.name || ""}() { [native code] }`;
                        },
                        configurable: true,
                    });
                } catch (_) {}
            } else if (item && typeof item === "object") {
                for (const key of Object.getOwnPropertyNames(item)) {
                    if (typeof item[key] === "function") _maskAsNative(item[key]);
                }
            }
        }
    });

    // Per-isolate database registry so same-origin opens share underlying state
    // within a page load and can be cleanly snapshotted/restored across restarts.
    const _dbRegistry = new Map();

    // Deep-clone via structuredClone when available, falling back to JSON
    // round-trip so stored values never leak caller mutations.
    function _clone(v) {
        if (typeof globalThis.structuredClone === "function") {
            try { return globalThis.structuredClone(v); } catch (_e) {}
        }
        try { return JSON.parse(JSON.stringify(v)); } catch (_e) { return v; }
    }

    // Compare keys per IndexedDB ordering (number < string, with natural order
    // within each type).
    function _keyCmp(a, b) {
        if (typeof a === typeof b) {
            if (a < b) return -1;
            if (a > b) return 1;
            return 0;
        }
        if (typeof a === "number") return -1;
        if (typeof b === "number") return 1;
        return 0;
    }

    function _extractKey(value, keyPath) {
        if (!keyPath) return undefined;
        if (Array.isArray(keyPath)) {
            return keyPath.map((p) => value?.[p]);
        }
        const parts = String(keyPath).split(".");
        let cur = value;
        for (const p of parts) {
            if (cur == null) return undefined;
            cur = cur[p];
        }
        return cur;
    }

    class IDBRequest {
        constructor(source) {
            this.result = undefined;
            this.error = null;
            this.source = source || null;
            this.transaction = null;
            this.readyState = "pending";
            this.onsuccess = null;
            this.onerror = null;
            this._listeners = { success: [], error: [] };
        }
        addEventListener(type, listener) {
            if (!this._listeners[type]) this._listeners[type] = [];
            this._listeners[type].push(listener);
        }
        removeEventListener(type, listener) {
            const arr = this._listeners[type];
            if (!arr) return;
            const i = arr.indexOf(listener);
            if (i >= 0) arr.splice(i, 1);
        }
        _fireSuccess() {
            this.readyState = "done";
            queueMicrotask(() => {
                const ev = { target: this, type: "success" };
                if (typeof this.onsuccess === "function") {
                    try { this.onsuccess(ev); } catch (_e) {}
                }
                for (const l of (this._listeners.success || []).slice()) {
                    try { l.call(this, ev); } catch (_e) {}
                }
            });
        }
        _fireError(err) {
            this.readyState = "done";
            this.error = err;
            queueMicrotask(() => {
                const ev = { target: this, type: "error" };
                if (typeof this.onerror === "function") {
                    try { this.onerror(ev); } catch (_e) {}
                }
                for (const l of (this._listeners.error || []).slice()) {
                    try { l.call(this, ev); } catch (_e) {}
                }
            });
        }
    }

    class IDBOpenDBRequest extends IDBRequest {
        constructor() {
            super();
            this.onupgradeneeded = null;
            this.onblocked = null;
        }
    }

    class IDBKeyRange {
        constructor(lower, upper, lowerOpen, upperOpen) {
            this.lower = lower;
            this.upper = upper;
            this.lowerOpen = !!lowerOpen;
            this.upperOpen = !!upperOpen;
        }
        includes(key) {
            if (this.lower !== undefined) {
                const c = _keyCmp(key, this.lower);
                if (c < 0) return false;
                if (c === 0 && this.lowerOpen) return false;
            }
            if (this.upper !== undefined) {
                const c = _keyCmp(key, this.upper);
                if (c > 0) return false;
                if (c === 0 && this.upperOpen) return false;
            }
            return true;
        }
        static bound(lower, upper, lowerOpen = false, upperOpen = false) {
            return new IDBKeyRange(lower, upper, lowerOpen, upperOpen);
        }
        static only(value) {
            return new IDBKeyRange(value, value, false, false);
        }
        static lowerBound(lower, open = false) {
            return new IDBKeyRange(lower, undefined, open, false);
        }
        static upperBound(upper, open = false) {
            return new IDBKeyRange(undefined, upper, false, open);
        }
    }

    class IDBCursor {
        constructor(store, range, direction) {
            this.source = store;
            this.direction = direction || "next";
            this._store = store;
            this._range = range;
            this._keys = store._sortedKeys().filter((k) => !range || range.includes(k));
            if (this.direction === "prev" || this.direction === "prevunique") {
                this._keys.reverse();
            }
            this._idx = -1;
            this.key = undefined;
            this.primaryKey = undefined;
            this.value = undefined;
        }
        _advanceTo(idx) {
            this._idx = idx;
            if (idx < this._keys.length) {
                this.key = this._keys[idx];
                this.primaryKey = this.key;
                this.value = _clone(this._store._data.get(this.key));
            } else {
                this.key = undefined;
                this.primaryKey = undefined;
                this.value = undefined;
            }
        }
        continue(_targetKey) {
            this._step();
        }
        advance(count) {
            for (let i = 0; i < count; i++) this._step();
        }
        _step() {
            this._advanceTo(this._idx + 1);
            if (this._request) {
                const done = this._idx >= this._keys.length;
                this._request.result = done ? null : this;
                this._request._fireSuccess();
            }
        }
    }

    class IDBObjectStore {
        constructor(name, options, transaction) {
            this.name = name;
            this.keyPath = (options && options.keyPath !== undefined) ? options.keyPath : null;
            this.indexNames = [];
            this.autoIncrement = !!(options && options.autoIncrement);
            this.transaction = transaction || null;
            this._data = new Map();
            this._nextKey = 1;
            this._indexes = new Map();
        }
        _sortedKeys() {
            return [...this._data.keys()].sort(_keyCmp);
        }
        _resolveKey(value, explicitKey) {
            if (this.keyPath) {
                const extracted = _extractKey(value, this.keyPath);
                if (extracted !== undefined) return extracted;
                if (this.autoIncrement) return this._nextKey++;
                return undefined;
            }
            if (explicitKey !== undefined) return explicitKey;
            if (this.autoIncrement) return this._nextKey++;
            return undefined;
        }
        // Clone value and inject auto-incremented key along single or dotted
        // keyPaths (e.g. "id" or "meta.id") while refusing prototype-polluting segments.
        _prepareStoredValue(value, resolvedKey) {
            const cloned = _clone(value);
            if (
                this.autoIncrement &&
                typeof this.keyPath === "string" &&
                this.keyPath.length > 0 &&
                cloned &&
                typeof cloned === "object"
            ) {
                const parts = this.keyPath.split(".");
                let cur = cloned;
                let ok = true;
                for (let i = 0; i < parts.length - 1; i++) {
                    const seg = parts[i];
                    if (seg === "__proto__" || seg === "constructor" || seg === "prototype") {
                        ok = false;
                        break;
                    }
                    if (cur[seg] === undefined || cur[seg] === null) {
                        cur[seg] = {};
                    } else if (typeof cur[seg] !== "object") {
                        ok = false;
                        break;
                    }
                    cur = cur[seg];
                }
                const leaf = parts[parts.length - 1];
                if (
                    ok &&
                    leaf !== "__proto__" &&
                    leaf !== "constructor" &&
                    leaf !== "prototype" &&
                    cur[leaf] === undefined
                ) {
                    cur[leaf] = resolvedKey;
                }
            }
            return cloned;
        }
        put(value, key) {
            const r = new IDBRequest(this);
            const resolvedKey = this._resolveKey(value, key);
            if (resolvedKey === undefined) {
                r._fireError(new Error("DataError: no key"));
                return r;
            }
            this._data.set(resolvedKey, this._prepareStoredValue(value, resolvedKey));
            if (this.autoIncrement && typeof resolvedKey === "number" && resolvedKey >= this._nextKey) {
                this._nextKey = resolvedKey + 1;
            }
            r.result = resolvedKey;
            r._fireSuccess();
            return r;
        }
        add(value, key) {
            const r = new IDBRequest(this);
            const resolvedKey = this._resolveKey(value, key);
            if (resolvedKey === undefined) {
                r._fireError(new Error("DataError: no key"));
                return r;
            }
            if (this._data.has(resolvedKey)) {
                r._fireError(new Error("ConstraintError: key exists"));
                return r;
            }
            this._data.set(resolvedKey, this._prepareStoredValue(value, resolvedKey));
            if (this.autoIncrement && typeof resolvedKey === "number" && resolvedKey >= this._nextKey) {
                this._nextKey = resolvedKey + 1;
            }
            r.result = resolvedKey;
            r._fireSuccess();
            return r;
        }
        get(key) {
            const r = new IDBRequest(this);
            if (key instanceof IDBKeyRange) {
                for (const k of this._sortedKeys()) {
                    if (key.includes(k)) {
                        r.result = _clone(this._data.get(k));
                        r._fireSuccess();
                        return r;
                    }
                }
                r.result = undefined;
            } else {
                const v = this._data.get(key);
                r.result = v === undefined ? undefined : _clone(v);
            }
            r._fireSuccess();
            return r;
        }
        getAll(queryOrRange, count) {
            const r = new IDBRequest(this);
            const out = [];
            const limit = count ?? Infinity;
            for (const k of this._sortedKeys()) {
                if (out.length >= limit) break;
                if (queryOrRange == null) {
                    out.push(_clone(this._data.get(k)));
                } else if (queryOrRange instanceof IDBKeyRange) {
                    if (queryOrRange.includes(k)) out.push(_clone(this._data.get(k)));
                } else if (_keyCmp(k, queryOrRange) === 0) {
                    out.push(_clone(this._data.get(k)));
                }
            }
            r.result = out;
            r._fireSuccess();
            return r;
        }
        getAllKeys(queryOrRange, count) {
            const r = new IDBRequest(this);
            const out = [];
            const limit = count ?? Infinity;
            for (const k of this._sortedKeys()) {
                if (out.length >= limit) break;
                if (queryOrRange == null) {
                    out.push(k);
                } else if (queryOrRange instanceof IDBKeyRange) {
                    if (queryOrRange.includes(k)) out.push(k);
                } else if (_keyCmp(k, queryOrRange) === 0) {
                    out.push(k);
                }
            }
            r.result = out;
            r._fireSuccess();
            return r;
        }
        delete(key) {
            const r = new IDBRequest(this);
            if (key instanceof IDBKeyRange) {
                for (const k of this._sortedKeys()) {
                    if (key.includes(k)) this._data.delete(k);
                }
            } else {
                this._data.delete(key);
            }
            r._fireSuccess();
            return r;
        }
        clear() {
            const r = new IDBRequest(this);
            this._data.clear();
            r._fireSuccess();
            return r;
        }
        count(query) {
            const r = new IDBRequest(this);
            if (query == null) {
                r.result = this._data.size;
            } else if (query instanceof IDBKeyRange) {
                let n = 0;
                for (const k of this._data.keys()) {
                    if (query.includes(k)) n++;
                }
                r.result = n;
            } else {
                r.result = this._data.has(query) ? 1 : 0;
            }
            r._fireSuccess();
            return r;
        }
        openCursor(range, direction) {
            const r = new IDBRequest(this);
            let rangeObj = null;
            if (range instanceof IDBKeyRange) rangeObj = range;
            else if (range != null) rangeObj = IDBKeyRange.only(range);
            const cursor = new IDBCursor(this, rangeObj, direction);
            cursor._request = r;
            queueMicrotask(() => cursor._step());
            return r;
        }
        _makeIndexHandle(idxDef) {
            const store = this;
            const matchIndexKey = (val, query) => {
                const ik = _extractKey(val, idxDef.keyPath);
                if (ik === undefined) return false;
                if (idxDef.multiEntry && Array.isArray(ik)) {
                    return ik.some((item) =>
                        query instanceof IDBKeyRange ? query.includes(item) : _keyCmp(item, query) === 0
                    );
                }
                return query instanceof IDBKeyRange ? query.includes(ik) : _keyCmp(ik, query) === 0;
            };
            return {
                name: idxDef.name,
                keyPath: idxDef.keyPath,
                unique: idxDef.unique,
                multiEntry: idxDef.multiEntry,
                objectStore: store,
                get(query) {
                    if (!idxDef.keyPath) return store.get(query);
                    const r = new IDBRequest(this);
                    r.result = undefined;
                    for (const k of store._sortedKeys()) {
                        const v = store._data.get(k);
                        if (matchIndexKey(v, query)) {
                            r.result = _clone(v);
                            break;
                        }
                    }
                    r._fireSuccess();
                    return r;
                },
                getAll(queryOrRange, count) {
                    if (!idxDef.keyPath) return store.getAll(queryOrRange, count);
                    const r = new IDBRequest(this);
                    const out = [];
                    const limit = count ?? Infinity;
                    for (const k of store._sortedKeys()) {
                        if (out.length >= limit) break;
                        const v = store._data.get(k);
                        if (queryOrRange == null || matchIndexKey(v, queryOrRange)) {
                            out.push(_clone(v));
                        }
                    }
                    r.result = out;
                    r._fireSuccess();
                    return r;
                },
                count(query) {
                    if (!idxDef.keyPath) return store.count(query);
                    const r = new IDBRequest(this);
                    let n = 0;
                    for (const k of store._sortedKeys()) {
                        const v = store._data.get(k);
                        if (query == null || matchIndexKey(v, query)) n++;
                    }
                    r.result = n;
                    r._fireSuccess();
                    return r;
                },
            };
        }
        createIndex(name, keyPath, options) {
            const idxDef = {
                name: String(name),
                keyPath: keyPath === undefined ? null : keyPath,
                unique: !!(options && options.unique),
                multiEntry: !!(options && options.multiEntry),
            };
            this._indexes.set(idxDef.name, idxDef);
            if (!this.indexNames.includes(idxDef.name)) this.indexNames.push(idxDef.name);
            return this._makeIndexHandle(idxDef);
        }
        index(name) {
            const idxDef = this._indexes.get(name);
            if (idxDef) return this._makeIndexHandle(idxDef);
            return {
                name,
                keyPath: null,
                unique: false,
                multiEntry: false,
                get: (k) => this.get(k),
                getAll: (q, c) => this.getAll(q, c),
                count: (q) => this.count(q),
            };
        }
    }

    class IDBTransaction {
        constructor(db, storeNames, mode) {
            this._db = db;
            this._storeNames = storeNames;
            this.mode = mode || "readonly";
            this.db = db;
            this.error = null;
            this.oncomplete = null;
            this.onerror = null;
            this.onabort = null;
            this._listeners = { complete: [], error: [], abort: [] };
            this._active = true;
            queueMicrotask(() => this._complete());
        }
        objectStore(name) {
            if (!this._db._stores.has(name)) {
                throw new Error("NotFoundError: store " + name);
            }
            const store = this._db._stores.get(name);
            store.transaction = this;
            return store;
        }
        commit() {
            this._complete();
        }
        abort() {
            this._active = false;
            const ev = { target: this, type: "abort" };
            if (typeof this.onabort === "function") {
                queueMicrotask(() => {
                    try { this.onabort(ev); } catch (_e) {}
                });
            }
        }
        addEventListener(type, listener) {
            if (!this._listeners[type]) this._listeners[type] = [];
            this._listeners[type].push(listener);
        }
        removeEventListener(type, listener) {
            const arr = this._listeners[type];
            if (!arr) return;
            const i = arr.indexOf(listener);
            if (i >= 0) arr.splice(i, 1);
        }
        _complete() {
            if (!this._active) return;
            this._active = false;
            const ev = { target: this, type: "complete" };
            if (typeof this.oncomplete === "function") {
                try { this.oncomplete(ev); } catch (_e) {}
            }
            for (const l of (this._listeners.complete || []).slice()) {
                try { l.call(this, ev); } catch (_e) {}
            }
        }
    }

    class IDBDatabase {
        constructor(name, version) {
            this.name = name;
            this.version = version;
            this._stores = new Map();
            this.objectStoreNames = [];
            this.onclose = null;
            this.onversionchange = null;
            this.onabort = null;
            this.onerror = null;
        }
        createObjectStore(name, options) {
            if (this._stores.has(name)) {
                throw new Error("ConstraintError: store already exists");
            }
            const store = new IDBObjectStore(name, options, null);
            this._stores.set(name, store);
            this.objectStoreNames.push(name);
            return store;
        }
        deleteObjectStore(name) {
            this._stores.delete(name);
            this.objectStoreNames = this.objectStoreNames.filter((n) => n !== name);
        }
        transaction(storeNames, mode) {
            const names = Array.isArray(storeNames) ? storeNames : [storeNames];
            return new IDBTransaction(this, names, mode);
        }
        close() {}
    }

    class IDBFactory {
        constructor() {
            Object.defineProperty(this, "_browserOxideReal", {
                value: true,
                enumerable: false,
                configurable: true,
            });
        }
        open(name, version) {
            const req = new IDBOpenDBRequest();
            const targetVersion = version || 1;
            let db = _dbRegistry.get(name);
            const oldVersion = db ? db.version : 0;
            if (!db) {
                db = new IDBDatabase(name, targetVersion);
                _dbRegistry.set(name, db);
            } else if (db.version < targetVersion) {
                db.version = targetVersion;
            }
            req.result = db;
            queueMicrotask(() => {
                if (oldVersion < targetVersion) {
                    const tx = new IDBTransaction(db, [], "versionchange");
                    req.transaction = tx;
                    const ev = {
                        target: req,
                        oldVersion,
                        newVersion: targetVersion,
                        type: "upgradeneeded",
                    };
                    if (typeof req.onupgradeneeded === "function") {
                        try { req.onupgradeneeded(ev); } catch (_e) {}
                    }
                    tx._complete();
                    req.transaction = null;
                }
                req._fireSuccess();
            });
            return req;
        }
        deleteDatabase(name) {
            const r = new IDBOpenDBRequest();
            _dbRegistry.delete(name);
            r._fireSuccess();
            return r;
        }
        databases() {
            return Promise.resolve(
                [..._dbRegistry.entries()].map(([name, db]) => ({
                    name,
                    version: db.version,
                }))
            );
        }
        cmp(a, b) {
            return _keyCmp(a, b);
        }
    }

    const _idbSerializeVal = (v) => {
        const wire = globalThis._browser_oxide;
        if (wire && typeof wire.serializeForWire === "function") {
            try { return wire.serializeForWire(v); } catch (_e) {}
        }
        return v;
    };
    const _idbDeserializeVal = (v) => {
        const wire = globalThis._browser_oxide;
        if (wire && typeof wire.deserializeFromWire === "function") {
            try { return wire.deserializeFromWire(v); } catch (_e) {}
        }
        return v;
    };

    // Non-constructable method-shorthand hooks for lossless snapshot export/import.
    const _exportIndexedDB = {
        __exportIndexedDB() {
            const databases = [];
            for (const [dbName, db] of _dbRegistry.entries()) {
                const stores = [];
                for (const [storeName, store] of db._stores.entries()) {
                    const indexes = [];
                    for (const idxName of store.indexNames) {
                        const def = store._indexes && store._indexes.get(idxName);
                        indexes.push({
                            name: idxName,
                            keyPath: def ? def.keyPath : null,
                            unique: def ? !!def.unique : false,
                            multiEntry: def ? !!def.multiEntry : false,
                        });
                    }
                    const records = [];
                    for (const k of store._sortedKeys()) {
                        records.push({
                            key: _idbSerializeVal(k),
                            value: _idbSerializeVal(store._data.get(k)),
                        });
                    }
                    stores.push({
                        name: storeName,
                        keyPath: store.keyPath,
                        autoIncrement: !!store.autoIncrement,
                        nextKey: store._nextKey || 1,
                        indexes,
                        records,
                    });
                }
                databases.push({
                    name: dbName,
                    version: db.version || 1,
                    stores,
                });
            }
            return JSON.stringify({ version: 1, databases });
        },
    }.__exportIndexedDB;

    const _importIndexedDB = {
        __importIndexedDB(input) {
            let parsed = input;
            if (typeof input === "string") {
                if (!input.trim()) {
                    _dbRegistry.clear();
                    return true;
                }
                try { parsed = JSON.parse(input); } catch (_e) { return false; }
            }
            if (!parsed || typeof parsed !== "object") return false;
            const dbs = Array.isArray(parsed.databases) ? parsed.databases : [];
            _dbRegistry.clear();
            for (const dbSpec of dbs) {
                if (!dbSpec || typeof dbSpec.name !== "string") continue;
                const db = new IDBDatabase(dbSpec.name, Number(dbSpec.version) || 1);
                const storeSpecs = Array.isArray(dbSpec.stores) ? dbSpec.stores : [];
                for (const stSpec of storeSpecs) {
                    if (!stSpec || typeof stSpec.name !== "string") continue;
                    // Guard against duplicate store names in malformed snapshots.
                    if (db._stores.has(stSpec.name)) continue;
                    const store = db.createObjectStore(stSpec.name, {
                        keyPath: stSpec.keyPath === undefined ? null : stSpec.keyPath,
                        autoIncrement: !!stSpec.autoIncrement,
                    });
                    if (typeof stSpec.nextKey === "number" && stSpec.nextKey >= 1) {
                        store._nextKey = stSpec.nextKey;
                    }
                    const idxSpecs = Array.isArray(stSpec.indexes) ? stSpec.indexes : [];
                    for (const idxSpec of idxSpecs) {
                        if (typeof idxSpec === "string") {
                            store.createIndex(idxSpec, null, {});
                        } else if (idxSpec && typeof idxSpec.name === "string") {
                            store.createIndex(idxSpec.name, idxSpec.keyPath ?? null, {
                                unique: !!idxSpec.unique,
                                multiEntry: !!idxSpec.multiEntry,
                            });
                        }
                    }
                    const recSpecs = Array.isArray(stSpec.records) ? stSpec.records : [];
                    for (const rec of recSpecs) {
                        if (!rec || typeof rec !== "object") continue;
                        const k = _idbDeserializeVal(rec.key);
                        const v = _idbDeserializeVal(rec.value);
                        store._data.set(k, v);
                        if (store.autoIncrement && typeof k === "number" && k >= store._nextKey) {
                            store._nextKey = k + 1;
                        }
                    }
                }
                _dbRegistry.set(db.name, db);
            }
            return true;
        },
    }.__importIndexedDB;

    Object.defineProperty(globalThis, "__exportIndexedDB", {
        value: _exportIndexedDB,
        writable: true,
        configurable: true,
        enumerable: false,
    });
    Object.defineProperty(globalThis, "__importIndexedDB", {
        value: _importIndexedDB,
        writable: true,
        configurable: true,
        enumerable: false,
    });
    if (globalThis._browser_oxide) {
        globalThis._browser_oxide.__exportIndexedDB = _exportIndexedDB;
        globalThis._browser_oxide.__importIndexedDB = _importIndexedDB;
    }

    globalThis.indexedDB = new IDBFactory();
    globalThis.IDBFactory = IDBFactory;
    globalThis.IDBDatabase = IDBDatabase;
    globalThis.IDBTransaction = IDBTransaction;
    globalThis.IDBObjectStore = IDBObjectStore;
    globalThis.IDBRequest = IDBRequest;
    globalThis.IDBOpenDBRequest = IDBOpenDBRequest;
    globalThis.IDBKeyRange = IDBKeyRange;
    globalThis.IDBCursor = IDBCursor;
    _maskAsNative(
        IDBFactory,
        IDBDatabase,
        IDBTransaction,
        IDBObjectStore,
        IDBRequest,
        IDBOpenDBRequest,
        IDBKeyRange,
        IDBCursor,
    );
})(globalThis);
