//! Stable numeric brand registry (`InterfaceId`) for all native V8 WebIDL
//! interfaces across Waves 1–6.

/// Stable numeric brand identifying every native WebIDL interface in Waves 1–6.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InterfaceId {
    // === Wave 1 (1..=20) ===
    DomException = 1,
    Event = 2,
    CustomEvent = 3,
    ErrorEvent = 4,
    MessageEvent = 5,
    PromiseRejectionEvent = 6,
    EventTarget = 7,
    AbortController = 8,
    AbortSignal = 9,
    Url = 10,
    UrlSearchParams = 11,
    TextEncoder = 12,
    TextDecoder = 13,
    Headers = 14,
    FormData = 15,
    Request = 16,
    Response = 17,
    Blob = 18,
    File = 19,
    FileReader = 20,

    // === Wave 2: Geometry (21..=27) ===
    DomRectReadOnly = 21,
    DomRect = 22,
    DomPointReadOnly = 23,
    DomPoint = 24,
    DomMatrixReadOnly = 25,
    DomMatrix = 26,
    DomQuad = 27,

    // === Wave 2: Messaging (28..=29) ===
    MessageChannel = 28,
    MessagePort = 29,

    // === Wave 2: Navigation & Storage (30..=33) ===
    History = 30,
    Location = 31,
    Storage = 32,
    StorageEvent = 33,

    // === Wave 2: Observers (34..=40) ===
    MutationObserver = 34,
    MutationRecord = 35,
    ResizeObserver = 36,
    ResizeObserverEntry = 37,
    ResizeObserverSize = 38,
    IntersectionObserver = 39,
    IntersectionObserverEntry = 40,

    // === Wave 2: Performance (41..=48) ===
    Performance = 41,
    PerformanceEntry = 42,
    PerformanceMark = 43,
    PerformanceMeasure = 44,
    PerformanceResourceTiming = 45,
    PerformanceNavigationTiming = 46,
    PerformanceObserver = 47,
    PerformanceObserverEntryList = 48,

    // === Wave 3A: Collections (49..=51) ===
    DomTokenList = 49,
    NodeList = 50,
    HtmlCollection = 51,

    // === Wave 3A: Range & Selection (52..=56) ===
    AbstractRange = 52,
    StaticRange = 53,
    Range = 54,
    Selection = 55,
    DomRectList = 56,

    // === Wave 3A: CSSOM (57..=65) ===
    CssStyleDeclaration = 57,
    StyleSheet = 58,
    CssStyleSheet = 59,
    StyleSheetList = 60,
    CssRule = 61,
    CssStyleRule = 62,
    CssRuleList = 63,
    MediaQueryList = 64,
    MediaQueryListEvent = 65,

    // === Wave 3A: Web Audio (66..=80) ===
    AudioBuffer = 66,
    AudioParam = 67,
    AudioNode = 68,
    AudioDestinationNode = 69,
    GainNode = 70,
    DynamicsCompressorNode = 71,
    BiquadFilterNode = 72,
    AnalyserNode = 73,
    AudioScheduledSourceNode = 74,
    OscillatorNode = 75,
    AudioBufferSourceNode = 76,
    BaseAudioContext = 77,
    AudioContext = 78,
    OfflineAudioContext = 79,
    OfflineAudioCompletionEvent = 80,

    // === Wave 3A: Speech (81..=84) ===
    SpeechSynthesis = 81,
    SpeechSynthesisUtterance = 82,
    SpeechSynthesisVoice = 83,
    SpeechSynthesisEvent = 84,

    // === Wave 3B: Core DOM Tree (85..=101, all Window-only) ===
    Node = 85,
    Attr = 86,
    NamedNodeMap = 87,
    CharacterData = 88,
    Text = 89,
    Comment = 90,
    DocumentType = 91,
    DocumentFragment = 92,
    ShadowRoot = 93,
    Element = 94,
    DomStringMap = 95,
    HtmlElement = 96,
    SvgElement = 97,
    Document = 98,
    HtmlDocument = 99,
    HtmlTemplateElement = 100,
    HtmlIFrameElement = 101,

    // === Wave 4: Streams, Compression Streams & WebCrypto (102..=119, Window + Worker) ===
    ReadableStream = 102,
    ReadableStreamDefaultReader = 103,
    ReadableStreamByobReader = 104,
    ReadableStreamDefaultController = 105,
    ReadableByteStreamController = 106,
    ReadableStreamByobRequest = 107,
    WritableStream = 108,
    WritableStreamDefaultWriter = 109,
    WritableStreamDefaultController = 110,
    TransformStream = 111,
    TransformStreamDefaultController = 112,
    ByteLengthQueuingStrategy = 113,
    CountQueuingStrategy = 114,
    CompressionStream = 115,
    DecompressionStream = 116,
    Crypto = 117,
    SubtleCrypto = 118,
    CryptoKey = 119,

    // === Canvas Path2D (120, Window + Worker) ===
    Path2D = 120,

    // === Wave 5: ImageBitmap & UI/DOM Events (121..=151) ===
    // [Exposed=(Window,Worker)] (121..=124)
    ImageBitmap = 121,
    ProgressEvent = 122,
    CloseEvent = 123,
    SecurityPolicyViolationEvent = 124,

    // [Exposed=Window] (125..=151)
    UiEvent = 125,
    MouseEvent = 126,
    PointerEvent = 127,
    WheelEvent = 128,
    DragEvent = 129,
    KeyboardEvent = 130,
    InputEvent = 131,
    FocusEvent = 132,
    CompositionEvent = 133,
    Touch = 134,
    TouchList = 135,
    TouchEvent = 136,
    AnimationEvent = 137,
    TransitionEvent = 138,
    ClipboardEvent = 139,
    HashChangeEvent = 140,
    PopStateEvent = 141,
    PageTransitionEvent = 142,
    SubmitEvent = 143,
    FormDataEvent = 144,
    ToggleEvent = 145,
    BeforeUnloadEvent = 146,
    DeviceMotionEvent = 147,
    DeviceMotionEventAcceleration = 148,
    DeviceMotionEventRotationRate = 149,
    DeviceOrientationEvent = 150,
    IdleDeadline = 151,

    // === Wave 6: Networking & Storage (152..=173) ===
    // [Exposed=(Window,Worker)] (152..=171)
    XmlHttpRequestEventTarget = 152,
    XmlHttpRequestUpload = 153,
    XmlHttpRequest = 154,
    WebSocket = 155,
    EventSource = 156,
    BroadcastChannel = 157,
    IdbFactory = 158,
    IdbRequest = 159,
    IdbOpenDbRequest = 160,
    IdbDatabase = 161,
    IdbTransaction = 162,
    IdbObjectStore = 163,
    IdbIndex = 164,
    IdbCursor = 165,
    IdbCursorWithValue = 166,
    IdbKeyRange = 167,
    IdbVersionChangeEvent = 168,
    Cache = 169,
    CacheStorage = 170,
    StorageManager = 171,

    // [Exposed=Window] (172..=173, Chrome 148 verified)
    CookieStore = 172,
    CookieChangeEvent = 173,
}

impl InterfaceId {
    /// Convert a raw internal-field integer back into an [`InterfaceId`].
    pub const fn from_i32(v: i32) -> Option<Self> {
        match v {
            1 => Some(Self::DomException),
            2 => Some(Self::Event),
            3 => Some(Self::CustomEvent),
            4 => Some(Self::ErrorEvent),
            5 => Some(Self::MessageEvent),
            6 => Some(Self::PromiseRejectionEvent),
            7 => Some(Self::EventTarget),
            8 => Some(Self::AbortController),
            9 => Some(Self::AbortSignal),
            10 => Some(Self::Url),
            11 => Some(Self::UrlSearchParams),
            12 => Some(Self::TextEncoder),
            13 => Some(Self::TextDecoder),
            14 => Some(Self::Headers),
            15 => Some(Self::FormData),
            16 => Some(Self::Request),
            17 => Some(Self::Response),
            18 => Some(Self::Blob),
            19 => Some(Self::File),
            20 => Some(Self::FileReader),
            21 => Some(Self::DomRectReadOnly),
            22 => Some(Self::DomRect),
            23 => Some(Self::DomPointReadOnly),
            24 => Some(Self::DomPoint),
            25 => Some(Self::DomMatrixReadOnly),
            26 => Some(Self::DomMatrix),
            27 => Some(Self::DomQuad),
            28 => Some(Self::MessageChannel),
            29 => Some(Self::MessagePort),
            30 => Some(Self::History),
            31 => Some(Self::Location),
            32 => Some(Self::Storage),
            33 => Some(Self::StorageEvent),
            34 => Some(Self::MutationObserver),
            35 => Some(Self::MutationRecord),
            36 => Some(Self::ResizeObserver),
            37 => Some(Self::ResizeObserverEntry),
            38 => Some(Self::ResizeObserverSize),
            39 => Some(Self::IntersectionObserver),
            40 => Some(Self::IntersectionObserverEntry),
            41 => Some(Self::Performance),
            42 => Some(Self::PerformanceEntry),
            43 => Some(Self::PerformanceMark),
            44 => Some(Self::PerformanceMeasure),
            45 => Some(Self::PerformanceResourceTiming),
            46 => Some(Self::PerformanceNavigationTiming),
            47 => Some(Self::PerformanceObserver),
            48 => Some(Self::PerformanceObserverEntryList),
            49 => Some(Self::DomTokenList),
            50 => Some(Self::NodeList),
            51 => Some(Self::HtmlCollection),
            52 => Some(Self::AbstractRange),
            53 => Some(Self::StaticRange),
            54 => Some(Self::Range),
            55 => Some(Self::Selection),
            56 => Some(Self::DomRectList),
            57 => Some(Self::CssStyleDeclaration),
            58 => Some(Self::StyleSheet),
            59 => Some(Self::CssStyleSheet),
            60 => Some(Self::StyleSheetList),
            61 => Some(Self::CssRule),
            62 => Some(Self::CssStyleRule),
            63 => Some(Self::CssRuleList),
            64 => Some(Self::MediaQueryList),
            65 => Some(Self::MediaQueryListEvent),
            66 => Some(Self::AudioBuffer),
            67 => Some(Self::AudioParam),
            68 => Some(Self::AudioNode),
            69 => Some(Self::AudioDestinationNode),
            70 => Some(Self::GainNode),
            71 => Some(Self::DynamicsCompressorNode),
            72 => Some(Self::BiquadFilterNode),
            73 => Some(Self::AnalyserNode),
            74 => Some(Self::AudioScheduledSourceNode),
            75 => Some(Self::OscillatorNode),
            76 => Some(Self::AudioBufferSourceNode),
            77 => Some(Self::BaseAudioContext),
            78 => Some(Self::AudioContext),
            79 => Some(Self::OfflineAudioContext),
            80 => Some(Self::OfflineAudioCompletionEvent),
            81 => Some(Self::SpeechSynthesis),
            82 => Some(Self::SpeechSynthesisUtterance),
            83 => Some(Self::SpeechSynthesisVoice),
            84 => Some(Self::SpeechSynthesisEvent),
            85 => Some(Self::Node),
            86 => Some(Self::Attr),
            87 => Some(Self::NamedNodeMap),
            88 => Some(Self::CharacterData),
            89 => Some(Self::Text),
            90 => Some(Self::Comment),
            91 => Some(Self::DocumentType),
            92 => Some(Self::DocumentFragment),
            93 => Some(Self::ShadowRoot),
            94 => Some(Self::Element),
            95 => Some(Self::DomStringMap),
            96 => Some(Self::HtmlElement),
            97 => Some(Self::SvgElement),
            98 => Some(Self::Document),
            99 => Some(Self::HtmlDocument),
            100 => Some(Self::HtmlTemplateElement),
            101 => Some(Self::HtmlIFrameElement),
            102 => Some(Self::ReadableStream),
            103 => Some(Self::ReadableStreamDefaultReader),
            104 => Some(Self::ReadableStreamByobReader),
            105 => Some(Self::ReadableStreamDefaultController),
            106 => Some(Self::ReadableByteStreamController),
            107 => Some(Self::ReadableStreamByobRequest),
            108 => Some(Self::WritableStream),
            109 => Some(Self::WritableStreamDefaultWriter),
            110 => Some(Self::WritableStreamDefaultController),
            111 => Some(Self::TransformStream),
            112 => Some(Self::TransformStreamDefaultController),
            113 => Some(Self::ByteLengthQueuingStrategy),
            114 => Some(Self::CountQueuingStrategy),
            115 => Some(Self::CompressionStream),
            116 => Some(Self::DecompressionStream),
            117 => Some(Self::Crypto),
            118 => Some(Self::SubtleCrypto),
            119 => Some(Self::CryptoKey),
            120 => Some(Self::Path2D),
            121 => Some(Self::ImageBitmap),
            122 => Some(Self::ProgressEvent),
            123 => Some(Self::CloseEvent),
            124 => Some(Self::SecurityPolicyViolationEvent),
            125 => Some(Self::UiEvent),
            126 => Some(Self::MouseEvent),
            127 => Some(Self::PointerEvent),
            128 => Some(Self::WheelEvent),
            129 => Some(Self::DragEvent),
            130 => Some(Self::KeyboardEvent),
            131 => Some(Self::InputEvent),
            132 => Some(Self::FocusEvent),
            133 => Some(Self::CompositionEvent),
            134 => Some(Self::Touch),
            135 => Some(Self::TouchList),
            136 => Some(Self::TouchEvent),
            137 => Some(Self::AnimationEvent),
            138 => Some(Self::TransitionEvent),
            139 => Some(Self::ClipboardEvent),
            140 => Some(Self::HashChangeEvent),
            141 => Some(Self::PopStateEvent),
            142 => Some(Self::PageTransitionEvent),
            143 => Some(Self::SubmitEvent),
            144 => Some(Self::FormDataEvent),
            145 => Some(Self::ToggleEvent),
            146 => Some(Self::BeforeUnloadEvent),
            147 => Some(Self::DeviceMotionEvent),
            148 => Some(Self::DeviceMotionEventAcceleration),
            149 => Some(Self::DeviceMotionEventRotationRate),
            150 => Some(Self::DeviceOrientationEvent),
            151 => Some(Self::IdleDeadline),
            152 => Some(Self::XmlHttpRequestEventTarget),
            153 => Some(Self::XmlHttpRequestUpload),
            154 => Some(Self::XmlHttpRequest),
            155 => Some(Self::WebSocket),
            156 => Some(Self::EventSource),
            157 => Some(Self::BroadcastChannel),
            158 => Some(Self::IdbFactory),
            159 => Some(Self::IdbRequest),
            160 => Some(Self::IdbOpenDbRequest),
            161 => Some(Self::IdbDatabase),
            162 => Some(Self::IdbTransaction),
            163 => Some(Self::IdbObjectStore),
            164 => Some(Self::IdbIndex),
            165 => Some(Self::IdbCursor),
            166 => Some(Self::IdbCursorWithValue),
            167 => Some(Self::IdbKeyRange),
            168 => Some(Self::IdbVersionChangeEvent),
            169 => Some(Self::Cache),
            170 => Some(Self::CacheStorage),
            171 => Some(Self::StorageManager),
            172 => Some(Self::CookieStore),
            173 => Some(Self::CookieChangeEvent),
            _ => None,
        }
    }

    /// Exact WebIDL interface name (used for `class_name`, `Symbol.toStringTag`,
    /// global property name, and error messages).
    pub const fn name(self) -> &'static str {
        match self {
            Self::DomException => "DOMException",
            Self::Event => "Event",
            Self::CustomEvent => "CustomEvent",
            Self::ErrorEvent => "ErrorEvent",
            Self::MessageEvent => "MessageEvent",
            Self::PromiseRejectionEvent => "PromiseRejectionEvent",
            Self::EventTarget => "EventTarget",
            Self::AbortController => "AbortController",
            Self::AbortSignal => "AbortSignal",
            Self::Url => "URL",
            Self::UrlSearchParams => "URLSearchParams",
            Self::TextEncoder => "TextEncoder",
            Self::TextDecoder => "TextDecoder",
            Self::Headers => "Headers",
            Self::FormData => "FormData",
            Self::Request => "Request",
            Self::Response => "Response",
            Self::Blob => "Blob",
            Self::File => "File",
            Self::FileReader => "FileReader",
            Self::DomRectReadOnly => "DOMRectReadOnly",
            Self::DomRect => "DOMRect",
            Self::DomPointReadOnly => "DOMPointReadOnly",
            Self::DomPoint => "DOMPoint",
            Self::DomMatrixReadOnly => "DOMMatrixReadOnly",
            Self::DomMatrix => "DOMMatrix",
            Self::DomQuad => "DOMQuad",
            Self::MessageChannel => "MessageChannel",
            Self::MessagePort => "MessagePort",
            Self::History => "History",
            Self::Location => "Location",
            Self::Storage => "Storage",
            Self::StorageEvent => "StorageEvent",
            Self::MutationObserver => "MutationObserver",
            Self::MutationRecord => "MutationRecord",
            Self::ResizeObserver => "ResizeObserver",
            Self::ResizeObserverEntry => "ResizeObserverEntry",
            Self::ResizeObserverSize => "ResizeObserverSize",
            Self::IntersectionObserver => "IntersectionObserver",
            Self::IntersectionObserverEntry => "IntersectionObserverEntry",
            Self::Performance => "Performance",
            Self::PerformanceEntry => "PerformanceEntry",
            Self::PerformanceMark => "PerformanceMark",
            Self::PerformanceMeasure => "PerformanceMeasure",
            Self::PerformanceResourceTiming => "PerformanceResourceTiming",
            Self::PerformanceNavigationTiming => "PerformanceNavigationTiming",
            Self::PerformanceObserver => "PerformanceObserver",
            Self::PerformanceObserverEntryList => "PerformanceObserverEntryList",
            Self::DomTokenList => "DOMTokenList",
            Self::NodeList => "NodeList",
            Self::HtmlCollection => "HTMLCollection",
            Self::AbstractRange => "AbstractRange",
            Self::StaticRange => "StaticRange",
            Self::Range => "Range",
            Self::Selection => "Selection",
            Self::DomRectList => "DOMRectList",
            Self::CssStyleDeclaration => "CSSStyleDeclaration",
            Self::StyleSheet => "StyleSheet",
            Self::CssStyleSheet => "CSSStyleSheet",
            Self::StyleSheetList => "StyleSheetList",
            Self::CssRule => "CSSRule",
            Self::CssStyleRule => "CSSStyleRule",
            Self::CssRuleList => "CSSRuleList",
            Self::MediaQueryList => "MediaQueryList",
            Self::MediaQueryListEvent => "MediaQueryListEvent",
            Self::AudioBuffer => "AudioBuffer",
            Self::AudioParam => "AudioParam",
            Self::AudioNode => "AudioNode",
            Self::AudioDestinationNode => "AudioDestinationNode",
            Self::GainNode => "GainNode",
            Self::DynamicsCompressorNode => "DynamicsCompressorNode",
            Self::BiquadFilterNode => "BiquadFilterNode",
            Self::AnalyserNode => "AnalyserNode",
            Self::AudioScheduledSourceNode => "AudioScheduledSourceNode",
            Self::OscillatorNode => "OscillatorNode",
            Self::AudioBufferSourceNode => "AudioBufferSourceNode",
            Self::BaseAudioContext => "BaseAudioContext",
            Self::AudioContext => "AudioContext",
            Self::OfflineAudioContext => "OfflineAudioContext",
            Self::OfflineAudioCompletionEvent => "OfflineAudioCompletionEvent",
            Self::SpeechSynthesis => "SpeechSynthesis",
            Self::SpeechSynthesisUtterance => "SpeechSynthesisUtterance",
            Self::SpeechSynthesisVoice => "SpeechSynthesisVoice",
            Self::SpeechSynthesisEvent => "SpeechSynthesisEvent",
            Self::Node => "Node",
            Self::Attr => "Attr",
            Self::NamedNodeMap => "NamedNodeMap",
            Self::CharacterData => "CharacterData",
            Self::Text => "Text",
            Self::Comment => "Comment",
            Self::DocumentType => "DocumentType",
            Self::DocumentFragment => "DocumentFragment",
            Self::ShadowRoot => "ShadowRoot",
            Self::Element => "Element",
            Self::DomStringMap => "DOMStringMap",
            Self::HtmlElement => "HTMLElement",
            Self::SvgElement => "SVGElement",
            Self::Document => "Document",
            Self::HtmlDocument => "HTMLDocument",
            Self::HtmlTemplateElement => "HTMLTemplateElement",
            Self::HtmlIFrameElement => "HTMLIFrameElement",
            Self::ReadableStream => "ReadableStream",
            Self::ReadableStreamDefaultReader => "ReadableStreamDefaultReader",
            Self::ReadableStreamByobReader => "ReadableStreamBYOBReader",
            Self::ReadableStreamDefaultController => "ReadableStreamDefaultController",
            Self::ReadableByteStreamController => "ReadableByteStreamController",
            Self::ReadableStreamByobRequest => "ReadableStreamBYOBRequest",
            Self::WritableStream => "WritableStream",
            Self::WritableStreamDefaultWriter => "WritableStreamDefaultWriter",
            Self::WritableStreamDefaultController => "WritableStreamDefaultController",
            Self::TransformStream => "TransformStream",
            Self::TransformStreamDefaultController => "TransformStreamDefaultController",
            Self::ByteLengthQueuingStrategy => "ByteLengthQueuingStrategy",
            Self::CountQueuingStrategy => "CountQueuingStrategy",
            Self::CompressionStream => "CompressionStream",
            Self::DecompressionStream => "DecompressionStream",
            Self::Crypto => "Crypto",
            Self::SubtleCrypto => "SubtleCrypto",
            Self::CryptoKey => "CryptoKey",
            Self::Path2D => "Path2D",
            Self::ImageBitmap => "ImageBitmap",
            Self::ProgressEvent => "ProgressEvent",
            Self::CloseEvent => "CloseEvent",
            Self::SecurityPolicyViolationEvent => "SecurityPolicyViolationEvent",
            Self::UiEvent => "UIEvent",
            Self::MouseEvent => "MouseEvent",
            Self::PointerEvent => "PointerEvent",
            Self::WheelEvent => "WheelEvent",
            Self::DragEvent => "DragEvent",
            Self::KeyboardEvent => "KeyboardEvent",
            Self::InputEvent => "InputEvent",
            Self::FocusEvent => "FocusEvent",
            Self::CompositionEvent => "CompositionEvent",
            Self::Touch => "Touch",
            Self::TouchList => "TouchList",
            Self::TouchEvent => "TouchEvent",
            Self::AnimationEvent => "AnimationEvent",
            Self::TransitionEvent => "TransitionEvent",
            Self::ClipboardEvent => "ClipboardEvent",
            Self::HashChangeEvent => "HashChangeEvent",
            Self::PopStateEvent => "PopStateEvent",
            Self::PageTransitionEvent => "PageTransitionEvent",
            Self::SubmitEvent => "SubmitEvent",
            Self::FormDataEvent => "FormDataEvent",
            Self::ToggleEvent => "ToggleEvent",
            Self::BeforeUnloadEvent => "BeforeUnloadEvent",
            Self::DeviceMotionEvent => "DeviceMotionEvent",
            Self::DeviceMotionEventAcceleration => "DeviceMotionEventAcceleration",
            Self::DeviceMotionEventRotationRate => "DeviceMotionEventRotationRate",
            Self::DeviceOrientationEvent => "DeviceOrientationEvent",
            Self::IdleDeadline => "IdleDeadline",
            Self::XmlHttpRequestEventTarget => "XMLHttpRequestEventTarget",
            Self::XmlHttpRequestUpload => "XMLHttpRequestUpload",
            Self::XmlHttpRequest => "XMLHttpRequest",
            Self::WebSocket => "WebSocket",
            Self::EventSource => "EventSource",
            Self::BroadcastChannel => "BroadcastChannel",
            Self::IdbFactory => "IDBFactory",
            Self::IdbRequest => "IDBRequest",
            Self::IdbOpenDbRequest => "IDBOpenDBRequest",
            Self::IdbDatabase => "IDBDatabase",
            Self::IdbTransaction => "IDBTransaction",
            Self::IdbObjectStore => "IDBObjectStore",
            Self::IdbIndex => "IDBIndex",
            Self::IdbCursor => "IDBCursor",
            Self::IdbCursorWithValue => "IDBCursorWithValue",
            Self::IdbKeyRange => "IDBKeyRange",
            Self::IdbVersionChangeEvent => "IDBVersionChangeEvent",
            Self::Cache => "Cache",
            Self::CacheStorage => "CacheStorage",
            Self::StorageManager => "StorageManager",
            Self::CookieStore => "CookieStore",
            Self::CookieChangeEvent => "CookieChangeEvent",
        }
    }

    /// Direct parent WebIDL interface, if any, within the Waves 1–3B hierarchy.
    pub const fn parent(self) -> Option<Self> {
        match self {
            Self::CustomEvent
            | Self::ErrorEvent
            | Self::MessageEvent
            | Self::PromiseRejectionEvent
            | Self::StorageEvent
            | Self::MediaQueryListEvent
            | Self::OfflineAudioCompletionEvent
            | Self::SpeechSynthesisEvent
            | Self::ProgressEvent
            | Self::CloseEvent
            | Self::SecurityPolicyViolationEvent
            | Self::UiEvent
            | Self::AnimationEvent
            | Self::TransitionEvent
            | Self::ClipboardEvent
            | Self::HashChangeEvent
            | Self::PopStateEvent
            | Self::PageTransitionEvent
            | Self::SubmitEvent
            | Self::FormDataEvent
            | Self::ToggleEvent
            | Self::BeforeUnloadEvent
            | Self::DeviceMotionEvent
            | Self::DeviceOrientationEvent
            | Self::IdbVersionChangeEvent
            | Self::CookieChangeEvent => Some(Self::Event),
            Self::MouseEvent
            | Self::KeyboardEvent
            | Self::InputEvent
            | Self::FocusEvent
            | Self::CompositionEvent
            | Self::TouchEvent => Some(Self::UiEvent),
            Self::PointerEvent | Self::WheelEvent | Self::DragEvent => Some(Self::MouseEvent),
            Self::AbortSignal
            | Self::FileReader
            | Self::MessagePort
            | Self::Performance
            | Self::MediaQueryList
            | Self::AudioNode
            | Self::BaseAudioContext
            | Self::SpeechSynthesis
            | Self::SpeechSynthesisUtterance
            | Self::Node
            | Self::XmlHttpRequestEventTarget
            | Self::WebSocket
            | Self::EventSource
            | Self::BroadcastChannel
            | Self::IdbRequest
            | Self::IdbDatabase
            | Self::IdbTransaction
            | Self::CookieStore => Some(Self::EventTarget),
            Self::XmlHttpRequestUpload | Self::XmlHttpRequest => {
                Some(Self::XmlHttpRequestEventTarget)
            }
            Self::IdbOpenDbRequest => Some(Self::IdbRequest),
            Self::IdbCursorWithValue => Some(Self::IdbCursor),
            Self::File => Some(Self::Blob),
            Self::DomRect => Some(Self::DomRectReadOnly),
            Self::DomPoint => Some(Self::DomPointReadOnly),
            Self::DomMatrix => Some(Self::DomMatrixReadOnly),
            Self::PerformanceMark | Self::PerformanceMeasure | Self::PerformanceResourceTiming => {
                Some(Self::PerformanceEntry)
            }
            Self::PerformanceNavigationTiming => Some(Self::PerformanceResourceTiming),
            Self::StaticRange | Self::Range => Some(Self::AbstractRange),
            Self::CssStyleSheet => Some(Self::StyleSheet),
            Self::CssStyleRule => Some(Self::CssRule),
            Self::AudioDestinationNode
            | Self::GainNode
            | Self::DynamicsCompressorNode
            | Self::BiquadFilterNode
            | Self::AnalyserNode
            | Self::AudioScheduledSourceNode => Some(Self::AudioNode),
            Self::OscillatorNode | Self::AudioBufferSourceNode => {
                Some(Self::AudioScheduledSourceNode)
            }
            Self::AudioContext | Self::OfflineAudioContext => Some(Self::BaseAudioContext),
            Self::Attr
            | Self::CharacterData
            | Self::DocumentType
            | Self::DocumentFragment
            | Self::Element
            | Self::Document => Some(Self::Node),
            Self::Text | Self::Comment => Some(Self::CharacterData),
            Self::ShadowRoot => Some(Self::DocumentFragment),
            Self::HtmlElement | Self::SvgElement => Some(Self::Element),
            Self::HtmlDocument => Some(Self::Document),
            Self::HtmlTemplateElement | Self::HtmlIFrameElement => Some(Self::HtmlElement),
            _ => None,
        }
    }

    /// Returns `true` iff this interface is `[Exposed=Window]` only and must
    /// NOT be installed into `DedicatedWorkerGlobalScope`.
    pub const fn is_window_only(self) -> bool {
        matches!(self as i32, 49..=101 | 125..=151 | 172..=173)
            || matches!(
                self,
                Self::History
                    | Self::Location
                    | Self::Storage
                    | Self::StorageEvent
                    | Self::MutationObserver
                    | Self::MutationRecord
                    | Self::ResizeObserver
                    | Self::ResizeObserverEntry
                    | Self::ResizeObserverSize
                    | Self::IntersectionObserver
                    | Self::IntersectionObserverEntry
                    | Self::PerformanceNavigationTiming
            )
    }

    /// Returns `true` iff `self` is `base` or inherits (directly or transitively)
    /// from `base`.
    pub const fn is_subtype_of(self, base: Self) -> bool {
        let mut cur = Some(self);
        while let Some(id) = cur {
            if id as i32 == base as i32 {
                return true;
            }
            cur = id.parent();
        }
        false
    }
}
