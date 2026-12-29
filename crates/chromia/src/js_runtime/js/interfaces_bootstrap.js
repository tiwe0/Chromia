/**
 * Interface bootstrap — defines standard Web IDL classes.
 * Runs FIRST to ensure these globals are available to all other scripts.
 */
((globalThis) => {
    function _define(name, cls) {
        if (Object.getOwnPropertyDescriptor(globalThis, name)) {
            return;
        }
        if (cls && cls.prototype) {
            Object.defineProperty(cls.prototype, Symbol.toStringTag, {
                value: name, configurable: true
            });
        }
        Object.defineProperty(globalThis, name, {
            value: cls, configurable: true, writable: true, enumerable: false
        });
    }

    // Constructable interfaces — keep as real classes.
    _define("EventTarget", class EventTarget {});
    _define("Event", class Event {});

    // Need minimal Request/Response/Headers for fetch
    _define("Headers", class Headers {});
    _define("Request", class Request {});
    _define("Response", class Response {});

    function _stub(name, base = Object) {
        const C = function() {
            throw new TypeError("Failed to construct '" + name + "': Illegal constructor");
        };
        if (base !== Object) {
            C.prototype = Object.create(base.prototype);
            C.prototype.constructor = C;
        }
        Object.defineProperty(C, "name", { value: name, configurable: true });
        Object.defineProperty(C.prototype, Symbol.toStringTag, { value: name, configurable: true });
        return C;
    }

    // Phase J: The definitive list was too large for Deno's snapshotting callback tracker.
    // We will stick to a large but verified subset.
    const _rest = ["AudioContext", "BaseAudioContext", "OfflineAudioContext", "AbortController",
"AbortSignal","AbsoluteOrientationSensor","AbstractRange","Accelerometer","AggregateError","AnalyserNode","Animation","AnimationEffect","AnimationEvent","AnimationPlaybackEvent","AnimationTimeline","AnimationTrigger","ArrayBuffer","AsyncDisposableStack","Attr","Audio","AudioBuffer","AudioBufferSourceNode","AudioData","AudioDecoder","AudioDestinationNode","AudioEncoder","AudioListener","AudioNode","AudioParam","AudioParamMap","AudioPlaybackStats","AudioProcessingEvent","AudioScheduledSourceNode","AudioSinkInfo","AudioWorklet","AudioWorkletNode","AuthenticatorAssertionResponse","AuthenticatorAttestationResponse","AuthenticatorResponse","BackgroundFetchManager","BackgroundFetchRecord","BackgroundFetchRegistration","BarProp","BatteryManager","BeforeInstallPromptEvent","BeforeUnloadEvent","BigInt64Array","BigUint64Array","BiquadFilterNode","Blob","BlobEvent","BroadcastChannel","BrowserCaptureMediaStreamTrack","ByteLengthQueuingStrategy","CDATASection","CSPViolationReportBody","CSS","CSSAnimation","CSSConditionRule","CSSContainerRule","CSSCounterStyleRule","CSSFontFaceRule","CSSFontFeatureValuesRule","CSSFontPaletteValuesRule","CSSFunctionDeclarations","CSSFunctionDescriptors","CSSFunctionRule","CSSGroupingRule","CSSImageValue","CSSImportRule","CSSKeyframeRule","CSSKeyframesRule","CSSKeywordValue","CSSLayerBlockRule","CSSLayerStatementRule","CSSMarginRule","CSSMathClamp","CSSMathInvert","CSSMathMax","CSSMathMin","CSSMathNegate","CSSMathProduct","CSSMathSum","CSSMathValue","CSSMatrixComponent","CSSMediaRule","CSSNamespaceRule","CSSNestedDeclarations","CSSNumericArray","CSSNumericValue","CSSPageRule","CSSPerspective","CSSPositionTryDescriptors","CSSPositionTryRule","CSSPositionValue","CSSPropertyRule","CSSPseudoElement","CSSRotate","CSSRule","CSSRuleList","CSSScale","CSSScopeRule","CSSSkew","CSSSkewX","CSSSkewY","CSSStartingStyleRule","CSSStyleDeclaration","CSSStyleRule","CSSStyleSheet","CSSStyleValue","CSSSupportsRule","CSSTransformComponent","CSSTransformValue","CSSTransition","CSSTranslate","CSSUnitValue","CSSUnparsedValue","CSSVariableReferenceValue","CSSViewTransitionRule","Cache","CacheStorage","CanvasCaptureMediaStreamTrack","CanvasGradient","CanvasPattern","CanvasRenderingContext2D","CaptureController","CaretPosition","ChannelMergerNode","ChannelSplitterNode","ChapterInformation","CharacterBoundsUpdateEvent","CharacterData","Clipboard","ClipboardChangeEvent","ClipboardEvent","ClipboardItem","CloseEvent","CloseWatcher","CommandEvent","Comment","CompositionEvent","CompressionStream","ConstantSourceNode","ContentVisibilityAutoStateChangeEvent","ConvolverNode","CookieChangeEvent","CookieStore","CookieStoreManager","CountQueuingStrategy","CrashReportContext","CreateMonitor","Credential","CredentialsContainer","CropTarget","CryptoKey","CustomElementRegistry","CustomEvent","CustomStateSet","DOMError","DOMException","DOMImplementation","DOMMatrix","DOMMatrixReadOnly","DOMParser","DOMPoint","DOMPointReadOnly","DOMQuad","DOMRect","DOMRectList","DOMRectReadOnly","DOMStringList","DOMStringMap","DOMTokenList","DataTransfer","DataTransferItem","DataTransferItemList","DecompressionStream","DelayNode","DelegatedInkTrailPresenter","DeviceMotionEvent","DeviceMotionEventAcceleration","DeviceMotionEventRotationRate","DeviceOrientationEvent","DevicePosture","DigitalCredential","DisposableStack","Document","DocumentFragment","DocumentPictureInPicture","DocumentPictureInPictureEvent","DocumentTimeline","DocumentType","DragEvent","DynamicsCompressorNode","EditContext","Element","ElementInternals","EncodedAudioChunk","EncodedVideoChunk","ErrorEvent","EvalError","EventCounts","EventSource","External","FeaturePolicy","FederatedCredential","Fence","FencedFrameConfig","FetchLaterResult","File","FileList","FileReader","FileSystemDirectoryHandle","FileSystemFileHandle","FileSystemHandle","FileSystemObserver","FileSystemWritableFileStream","FinalizationRegistry","Float16Array","FocusEvent","FontData","FontFace","FontFaceSetLoadEvent","FormData","FormDataEvent","FragmentDirective","GPU","GPUAdapter","GPUAdapterInfo","GPUBindGroup","GPUBindGroupLayout","GPUBuffer","GPUBufferUsage","GPUCanvasContext","GPUColorWrite","GPUCommandBuffer","GPUCommandEncoder","GPUCompilationInfo","GPUCompilationMessage","GPUComputePassEncoder","GPUComputePipeline","GPUDevice","GPUDeviceLostInfo","GPUError","GPUExternalTexture","GPUInternalError","GPUMapMode","GPUOutOfMemoryError","GPUPipelineError","GPUPipelineLayout","GPUQuerySet","GPUQueue","GPURenderBundle","GPURenderBundleEncoder","GPURenderPassEncoder","GPURenderPipeline","GPUSampler","GPUShaderModule","GPUShaderStage","GPUSupportedFeatures","GPUSupportedLimits","GPUTexture","GPUTextureUsage","GPUTextureView","GPUUncapturedErrorEvent","GPUValidationError","GainNode","Gamepad","GamepadButton","GamepadEvent","GamepadHapticActuator","Geolocation","GeolocationCoordinates","GeolocationPosition","GeolocationPositionError","GravitySensor","Gyroscope","HID","HIDConnectionEvent","HIDDevice","HIDInputReportEvent","HTMLAllCollection","HTMLEmbedElement","HTMLFencedFrameElement","HTMLFieldSetElement","HTMLFontElement","HTMLFormControlsCollection","HTMLFormElement","HTMLFrameElement","HTMLFrameSetElement","HTMLGeolocationElement","HTMLHRElement","HTMLHeadElement","HTMLHeadingElement","HTMLHtmlElement","HTMLIFrameElement","HTMLImageElement","HTMLInputElement","HTMLLabelElement","HTMLLegendElement","HTMLLIElement","HTMLLinkElement","HTMLMapElement","HTMLMarqueeElement","HTMLMediaElement","HTMLMenuElement","HTMLMetaElement","HTMLMeterElement","HTMLModElement","HTMLObjectElement","HTMLOListElement","HTMLOptGroupElement","HTMLOptionElement","HTMLOptionsCollection","HTMLOutputElement","HTMLParagraphElement","HTMLParamElement","HTMLPictureElement","HTMLPreElement","HTMLProgressElement","HTMLQuoteElement","HTMLScriptElement","HTMLSelectElement","HTMLSlotElement","HTMLSourceElement","HTMLSpanElement","HTMLStyleElement","HTMLTableCaptionElement","HTMLTableCellElement","HTMLTableColElement","HTMLTableElement","HTMLTableRowElement","HTMLTableSectionElement","HTMLTemplateElement","HTMLTextAreaElement","HTMLTimeElement","HTMLTitleElement","HTMLTrackElement","HTMLUListElement","HTMLUnknownElement","HTMLVideoElement","HashChangeEvent","Highlight","HighlightRegistry","IDBCursor","IDBCursorWithValue","IDBDatabase","IDBFactory","IDBIndex","IDBKeyRange","IDBObjectStore","IDBOpenDBRequest","IDBRecord","IDBRequest","IDBTransaction","IDBVersionChangeEvent","IIRFilterNode","IdentityCredential","IdentityCredentialError","IdentityProvider","IdleDeadline","IdleDetector","Image","ImageBitmap","ImageBitmapRenderingContext","ImageCapture","ImageData","ImageDecoder","ImageTrack","ImageTrackList","Ink","InputDeviceInfo","InputEvent","IntegrityViolationReportBody","InterestEvent","IntersectionObserver","IntersectionObserverEntry","Iterator","Keyboard","KeyboardEvent","KeyboardLayoutMap","KeyframeEffect","LanguageDetector","LargestContentfulPaint","LaunchParams","LaunchQueue","LayoutShift","LayoutShiftAttribution","LinearAccelerationSensor","Lock","LockManager","Magnetometer","MathMLElement","MediaCapabilities","MediaDeviceInfo","MediaDevices","MediaElementAudioSourceNode","MediaEncryptedEvent","MediaError","MediaKeyMessageEvent","MediaKeySession","MediaKeyStatusMap","MediaKeySystemAccess","MediaKeys","MediaList","MediaMetadata","MediaQueryList","MediaQueryListEvent","MediaRecorder","MediaSource","MediaSourceHandle","MediaStreamAudioDestinationNode","MediaStreamAudioSourceNode","MediaStreamEvent","MediaStreamTrackAudioStats","MediaStreamTrackEvent","MediaStreamTrackGenerator","MediaStreamTrackProcessor","MediaStreamTrackVideoStats","MessageChannel","MessageEvent","MessagePort","MimeType","MimeTypeArray","MouseEvent","MutationObserver","MutationRecord","NamedNodeMap","NavigateEvent","Navigation","NavigationActivation","NavigationCurrentEntryChangeEvent","NavigationDestination","NavigationHistoryEntry","NavigationPrecommitController","NavigationPreloadManager","NavigationTransition","NavigatorLogin","NavigatorManagedData","NavigatorUAData","NetworkInformation","Node","NodeFilter","NodeIterator","NodeList","NotRestoredReasonDetails","NotRestoredReasons","Notification","OTPCredential","Observable","OfflineAudioCompletionEvent","OffscreenCanvas","OffscreenCanvasRenderingContext2D","Option","OrientationSensor","Origin","OscillatorNode","OverconstrainedError","PageRevealEvent","PageSwapEvent","PageTransitionEvent","PannerNode","PasswordCredential","PaymentAddress","PaymentManager","PaymentMethodChangeEvent","PaymentRequest","PaymentRequestUpdateEvent","PaymentResponse","PerformanceElementTiming","PerformanceEntry","PerformanceEventTiming","PerformanceLongAnimationFrameTiming","PerformanceLongTaskTiming","PerformanceMark","PerformanceMeasure","PerformanceNavigation","PerformanceNavigationTiming","PerformanceObserver","PerformanceObserverEntryList","PerformancePaintTiming","PerformanceResourceTiming","PerformanceScriptTiming","PerformanceServerTiming","PerformanceTiming","PerformanceTimingConfidence","PeriodicSyncManager","PeriodicWave","PermissionStatus","PictureInPictureEvent","Plugin","PluginArray","PointerEvent","PopStateEvent","Presentation","PresentationAvailability","PresentationConnection","PresentationConnectionAvailableEvent","PresentationConnectionCloseEvent","PresentationConnectionList","PresentationReceiver","PresentationRequest","PressureObserver","PressureRecord","ProcessingInstruction","Profiler","ProgressEvent","PromiseRejectionEvent","ProtectedAudience","PublicKeyCredential","PushManager","PushSubscription","PushSubscriptionOptions","QuotaExceededError","RTCCertificate","RTCDTMFSender","RTCDTMFToneChangeEvent","RTCDataChannel","RTCDataChannelEvent","RTCDtlsTransport","RTCEncodedAudioFrame","RTCEncodedVideoFrame","RTCError","RTCErrorEvent","RTCIceCandidate","RTCIceTransport","RTCPeerConnection","RTCPeerConnectionIceErrorEvent","RTCPeerConnectionIceEvent","RTCRtpReceiver","RTCRtpScriptTransform","RTCRtpSender","RTCRtpTransceiver","RTCSctpTransport","RTCSessionDescription","RTCStatsReport","RTCTrackEvent","RadioNodeList","Range","ReadableByteStreamController","ReadableStream","ReadableStreamBYOBReader","ReadableStreamBYOBRequest","ReadableStreamDefaultController","ReadableStreamDefaultReader","RelativeOrientationSensor","RemotePlayback","ReportBody","ReportingObserver","ResizeObserver","ResizeObserverEntry","ResizeObserverSize","RestrictionTarget","SVGAElement","SVGAngle","SVGAnimateElement","SVGAnimateMotionElement","SVGAnimateTransformElement","SVGAnimatedAngle","SVGAnimatedBoolean","SVGAnimatedEnumeration","SVGAnimatedInteger","SVGAnimatedLength","SVGAnimatedLengthList","SVGAnimatedNumber","SVGAnimatedNumberList","SVGAnimatedPreserveAspectRatio","SVGAnimatedRect","SVGAnimatedString","SVGAnimatedTransformList","SVGAnimationElement","SVGCircleElement","SVGClipPathElement","SVGComponentTransferFunctionElement","SVGDefsElement","SVGDescElement","SVGElement","SVGEllipseElement","SVGFEBlendElement","SVGFEColorMatrixElement","SVGFEComponentTransferElement","SVGFECompositeElement","SVGFEConvolveMatrixElement","SVGFEDiffuseLightingElement","SVGFEDisplacementMapElement","SVGFEDistantLightElement","SVGFEDropShadowElement","SVGFEFloodElement","SVGFEFuncAElement","SVGFEFuncBElement","SVGFEFuncGElement","SVGFEFuncRElement","SVGFEGaussianBlurElement","SVGFEImageElement","SVGFEMergeElement","SVGFEMergeNodeElement","SVGFEMorphologyElement","SVGFEOffsetElement","SVGFEPointLightElement","SVGFESpecularLightingElement","SVGFESpotLightElement","SVGFETileElement","SVGFETurbulenceElement","SVGFilterElement","SVGForeignObjectElement","SVGGElement","SVGGeometryElement","SVGGradientElement","SVGGraphicsElement","SVGImageElement","SVGLength","SVGLengthList","SVGLineElement","SVGLinearGradientElement","SVGMPathElement","SVGMarkerElement","SVGMaskElement","SVGMatrix","SVGMetadataElement","SVGNumber","SVGNumberList","SVGPathElement","SVGPatternElement","SVGPoint","SVGPointList","SVGPolygonElement","SVGPolylineElement","SVGPreserveAspectRatio","SVGRadialGradientElement","SVGRect","SVGRectElement","SVGSVGElement","SVGScriptElement","SVGSetElement","SVGStopElement","SVGStringList","SVGStyleElement","SVGSwitchElement","SVGSymbolElement","SVGTSpanElement","SVGTextContentElement","SVGTextElement","SVGTextPathElement","SVGTextPositioningElement","SVGTitleElement","SVGTransform","SVGTransformList","SVGUnitTypes","SVGUseElement","SVGViewElement","Sanitizer","Scheduler","Scheduling","ScreenDetailed","ScreenDetails","ScriptProcessorNode","ScrollTimeline","SecurityPolicyViolationEvent","Selection","Sensor","SensorErrorEvent","Serial","SerialPort","ServiceWorker","ServiceWorkerContainer","ServiceWorkerRegistration","ShadowRoot","SharedStorage","SharedStorageWorklet","SourceBuffer","SourceBufferList","SpeechGrammar","SpeechGrammarList","SpeechRecognition","SpeechRecognitionAlternative","SpeechRecognitionErrorEvent","SpeechRecognitionEvent","SpeechRecognitionPhrase","SpeechSynthesis","SpeechSynthesisErrorEvent","SpeechSynthesisEvent","SpeechSynthesisUtterance","SpeechSynthesisVoice","StaticRange","StereoPannerNode","Storage","StorageBucket","StorageBucketManager","StorageEvent","StylePropertyMap","StylePropertyMapReadOnly","StyleSheet","StyleSheetList","SubmitEvent","Subscriber","SubtleCrypto","Summarizer","SuppressedError","SyncManager","TaskAttributionTiming","TaskController","TaskPriorityChangeEvent","TaskSignal","Temporal","TextDecoder","TextDecoderStream","TextEncoder","TextEncoderStream","TextEvent","TextFormat","TextFormatUpdateEvent","TextMetrics","TextTrack","TextTrackCue","TextTrackCueList","TextTrackList","TextUpdateEvent","TimeRanges","TimelineTrigger","TimelineTriggerRange","TimelineTriggerRangeList","ToggleEvent","Touch","TouchEvent","TouchList","TrackEvent","TransformStream","TransformStreamDefaultController","TransitionEvent","Translator","TreeWalker","TrustedHTML","TrustedScript","TrustedScriptURL","TrustedTypePolicy","TrustedTypePolicyFactory","UIEvent","URLPattern","URLSearchParams","USBAlternateInterface","USBConfiguration","USBConnectionEvent","USBDevice","USBEndpoint","USBInTransferResult","USBInterface","USBIsochronousInTransferPacket","USBIsochronousInTransferResult","USBIsochronousOutPacket","USBIsochronousOutTransferResult","USBOutTransferResult","UserActivation","VTTCue","ValidityState","VideoColorSpace","VideoFrame","VideoPlaybackQuality","ViewTimeline","ViewTransition","ViewTransitionTypeSet","Viewport","VirtualKeyboard","VirtualKeyboardGeometryChangeEvent","VisibilityStateEntry","VisualViewport","WGSLLanguageFeatures","WakeLock","WakeLockSentinel","WaveShaperNode","WebGL2RenderingContext","WebGLActiveInfo","WebGLBuffer","WebGLContextEvent","WebGLFramebuffer","WebGLObject","WebGLProgram","WebGLQuery","WebGLRenderbuffer","WebGLRenderingContext","WebGLSampler","WebGLShader","WebGLShaderPrecisionFormat","WebGLSync","WebGLTexture","WebGLTransformFeedback","WebGLUniformLocation","WebGLVertexArrayObject","WebKitCSSMatrix","WebKitMutationObserver","WebSocket","WebSocketError","WebSocketStream","WebTransport","WebTransportBidirectionalStream","WebTransportDatagramDuplexStream","WebTransportError","WheelEvent","WindowControlsOverlay","WindowControlsOverlayGeometryChangeEvent","Worker","Worklet","WritableStream","WritableStreamDefaultController","WritableStreamDefaultWriter","XMLDocument","XMLHttpRequest","XMLHttpRequestEventTarget","XMLHttpRequestUpload","XMLSerializer","XPathEvaluator","XPathExpression","XPathResult","XRAnchor","XRAnchorSet","XRBoundedReferenceSpace","XRCPUDepthInformation","XRCamera","XRCompositionLayer","XRCubeLayer","XRCylinderLayer","XRDOMOverlayState","XRDepthInformation","XREquirectLayer","XRFrame","XRHand","XRHitTestResult","XRHitTestSource","XRInputSource","XRInputSourceArray","XRInputSourceEvent","XRInputSourcesChangeEvent","XRJointPose","XRJointSpace","XRLayer","XRLayerEvent","XRLightEstimate","XRLightProbe","XRPlane","XRPlaneSet","XRPose","XRProjectionLayer","XRQuadLayer","XRRay","XRReferenceSpace","XRReferenceSpaceEvent","XRRenderState","XRRigidTransform","XRSession","XRSessionEvent","XRSpace","XRSubImage","XRSystem","XRTransientInputHitTestResult","XRTransientInputHitTestSource","XRView","XRViewerPose","XRViewport","XRVisibilityMaskChangeEvent","XRWebGLBinding","XRWebGLDepthInformation","XRWebGLLayer","XRWebGLSubImage","XSLTProcessor","cookieStore","crashReport","createImageBitmap","credentialless","crossOriginIsolated","customElements","devicePixelRatio","documentPictureInPicture","event","fence","fetchLater","find","frameElement","getComputedStyle","getScreenDetails","getSelection","isSecureContext","launchQueue","locationbar","matchMedia","menubar","offscreenBuffering","originAgentCluster","personalbar","queryLocalFonts","queueMicrotask","releaseEvents","reportError","requestAnimationFrame","requestIdleCallback","sharedStorage","showDirectoryPicker","showOpenFilePicker","showSaveFilePicker","speechSynthesis","statusbar","structuredClone","styleMedia","toolbar","trustedTypes","viewport","visualViewport","webkitCancelAnimationFrame","webkitMediaStream","webkitRTCPeerConnection","webkitRequestAnimationFrame","webkitRequestFileSystem","webkitResolveLocalFileSystemURL","webkitSpeechGrammar","webkitSpeechGrammarList","webkitSpeechRecognition","webkitSpeechRecognitionError","webkitSpeechRecognitionEvent"];

    // Interfaces with real implementations later in the bootstrap chain or
    // installed natively in `webidl`. These would otherwise be stubbed here
    // with an `Illegal constructor` body. Skip them so snapshot builds and
    // Workers never stub Window-only interfaces or override native constructors.
    const _realImplLater = new Set([
        // File / form data
        "Blob", "File", "FileReader", "FormData",
        // Abort signal pair
        "AbortController", "AbortSignal",
        // Worker family (native V8 impls in webidl::workers + worker_ext)
        "Worker", "SharedWorker", "WorkerGlobalScope", "DedicatedWorkerGlobalScope",
        "ServiceWorker",
        // Messaging primitives
        "MessageChannel", "MessagePort", "BroadcastChannel",
        // Streams & Compression & WebCrypto (native Wave 4 WebIDL,
        // [Exposed=(Window,Worker)] — skipped here so snapshot builds never
        // stub them before native post-restore installation)
        "ReadableStream", "ReadableStreamDefaultReader", "ReadableStreamBYOBReader",
        "ReadableStreamDefaultController", "ReadableByteStreamController",
        "ReadableStreamBYOBRequest",
        "WritableStream", "WritableStreamDefaultWriter", "WritableStreamDefaultController",
        "TransformStream", "TransformStreamDefaultController",
        "ByteLengthQueuingStrategy", "CountQueuingStrategy",
        "CompressionStream", "DecompressionStream",
        "Crypto", "SubtleCrypto", "CryptoKey",
        // DOM geometry helpers (native Wave 2 WebIDL — skipped here so
        // Window-only WebKitCSSMatrix never stubs into Worker scope)
        "DOMException", "DOMMatrix", "DOMMatrixReadOnly", "DOMPoint",
        "DOMPointReadOnly", "DOMRect", "DOMRectReadOnly", "DOMQuad",
        "WebKitCSSMatrix",
        // Navigation & Storage (native Wave 2 WebIDL — Window-only)
        "History", "Location", "Storage", "StorageEvent",
        // Performance + observers (native Wave 2 WebIDL — skipped here so
        // Window-only interfaces never stub into DedicatedWorkerGlobalScope)
        "Performance", "PerformanceEntry", "PerformanceMark", "PerformanceMeasure",
        "PerformanceResourceTiming", "PerformanceNavigationTiming",
        "PerformanceObserver", "PerformanceObserverEntryList",
        "MutationObserver", "MutationRecord", "WebKitMutationObserver",
        "ResizeObserver", "ResizeObserverEntry", "ResizeObserverSize",
        "IntersectionObserver", "IntersectionObserverEntry",
        "ReportingObserver", "PressureObserver",
        // Misc real-implementations
        "EventSource", "OffscreenCanvas",
        // URL pair (native Wave 1 WebIDL)
        "URL", "URLSearchParams",
        // Wave 5 native WebIDL interfaces (ImageBitmap + 29 UI/DOM Events +
        // IdleDeadline) — skipped here so snapshot builds and Workers never
        // stub Window-only interfaces or override native constructors.
        "ImageBitmap", "ProgressEvent", "CloseEvent", "SecurityPolicyViolationEvent",
        "UIEvent", "MouseEvent", "PointerEvent", "WheelEvent", "DragEvent",
        "KeyboardEvent", "InputEvent", "FocusEvent", "CompositionEvent",
        "Touch", "TouchList", "TouchEvent",
        "AnimationEvent", "TransitionEvent", "ClipboardEvent",
        "HashChangeEvent", "PopStateEvent", "PageTransitionEvent",
        "SubmitEvent", "FormDataEvent", "ToggleEvent", "BeforeUnloadEvent",
        "DeviceMotionEvent", "DeviceMotionEventAcceleration",
        "DeviceMotionEventRotationRate", "DeviceOrientationEvent",
        "IdleDeadline",
        // Wave 3A Window-only native WebIDL interfaces (Collections, Range,
        // CSSOM, Web Audio + webkit aliases, Web Speech) — skipped here so
        // they never stub into DedicatedWorkerGlobalScope.
        "DOMTokenList", "NodeList", "HTMLCollection",
        "AbstractRange", "StaticRange", "Range", "DOMRectList", "Selection",
        "CSSStyleDeclaration", "StyleSheet", "CSSStyleSheet", "StyleSheetList",
        "CSSRule", "CSSStyleRule", "CSSRuleList",
        "MediaQueryList", "MediaQueryListEvent",
        "AudioBuffer", "AudioParam", "AudioNode", "AudioDestinationNode",
        "GainNode", "DynamicsCompressorNode", "BiquadFilterNode", "AnalyserNode",
        "AudioScheduledSourceNode", "OscillatorNode", "AudioBufferSourceNode",
        "BaseAudioContext", "AudioContext", "OfflineAudioContext",
        "OfflineAudioCompletionEvent", "webkitAudioContext", "webkitOfflineAudioContext",
        "SpeechSynthesis", "SpeechSynthesisUtterance",
        "SpeechSynthesisVoice", "SpeechSynthesisEvent",
        // Wave 3B Window-only native Core DOM WebIDL interfaces — skipped here
        // so they never stub into DedicatedWorkerGlobalScope.
        "Node", "Attr", "NamedNodeMap",
        "CharacterData", "Text", "Comment",
        "DocumentType", "DocumentFragment", "ShadowRoot",
        "Element", "DOMStringMap",
        "HTMLElement", "SVGElement",
        "Document", "HTMLDocument",
        "HTMLTemplateElement", "HTMLIFrameElement",
        // Wave 6 native WebIDL interfaces (Networking & Storage — skipped here
        // so snapshot builds and Workers never stub Window-only CookieStore /
        // CookieChangeEvent or override native constructors).
        "XMLHttpRequestEventTarget", "XMLHttpRequestUpload", "XMLHttpRequest",
        "WebSocket",
        "IDBFactory", "IDBRequest", "IDBOpenDBRequest", "IDBDatabase",
        "IDBTransaction", "IDBObjectStore", "IDBIndex", "IDBCursor",
        "IDBCursorWithValue", "IDBKeyRange", "IDBVersionChangeEvent",
        "Cache", "CacheStorage", "StorageManager",
        "CookieStore", "CookieChangeEvent",
        // Wave 7 native WebIDL interfaces (Graphics & Media: Canvas2D,
        // OffscreenCanvas, WebGL 1/2, Fonts, Media, WebRTC, WebGPU + 5 WebGPU
        // namespace objects — skipped here so snapshot builds and Workers never
        // stub Window-only interfaces or overwrite native constructors/namespaces).
        "CanvasRenderingContext2D", "CanvasGradient", "CanvasPattern",
        "TextMetrics", "ImageData", "OffscreenCanvasRenderingContext2D",
        "ImageBitmapRenderingContext",
        "WebGLObject", "WebGLRenderingContext", "WebGL2RenderingContext",
        "WebGLActiveInfo", "WebGLShaderPrecisionFormat", "WebGLUniformLocation",
        "WebGLContextEvent", "WebGLBuffer", "WebGLFramebuffer", "WebGLProgram",
        "WebGLQuery", "WebGLRenderbuffer", "WebGLSampler", "WebGLShader",
        "WebGLSync", "WebGLTexture", "WebGLTransformFeedback",
        "WebGLVertexArrayObject",
        "FontFace", "FontFaceSet", "FontFaceSetLoadEvent",
        "MediaSource", "MediaSourceHandle", "SourceBuffer", "SourceBufferList",
        "MediaCapabilities", "MediaStream", "MediaStreamTrack",
        "MediaStreamEvent", "MediaRecorder", "BlobEvent", "MediaSession",
        "MediaMetadata", "MediaDevices", "MediaDeviceInfo", "InputDeviceInfo",
        "TimeRanges", "MediaError",
        "RTCDataChannel", "RTCPeerConnection", "RTCSessionDescription",
        "RTCIceCandidate", "RTCPeerConnectionIceEvent", "RTCDataChannelEvent",
        "RTCTrackEvent", "RTCRtpSender", "RTCRtpReceiver", "RTCRtpTransceiver",
        "RTCStatsReport", "RTCError", "RTCErrorEvent", "RTCSctpTransport",
        "RTCDtlsTransport", "RTCIceTransport", "RTCCertificate",
        "GPU", "GPUAdapter", "GPUAdapterInfo", "GPUDevice", "GPUQueue",
        "GPUSupportedLimits", "GPUSupportedFeatures", "WGSLLanguageFeatures",
        "GPUCanvasContext", "GPUDeviceLostInfo", "GPUError",
        "GPUValidationError", "GPUOutOfMemoryError", "GPUInternalError",
        "GPUUncapturedErrorEvent", "GPUPipelineError",
        "GPUCompilationInfo", "GPUCompilationMessage",
        "GPUBuffer", "GPUTexture", "GPUTextureView", "GPUSampler",
        "GPUBindGroupLayout", "GPUPipelineLayout", "GPUBindGroup",
        "GPUShaderModule", "GPUComputePipeline", "GPURenderPipeline",
        "GPUCommandBuffer", "GPUCommandEncoder", "GPURenderPassEncoder",
        "GPUComputePassEncoder", "GPURenderBundle", "GPURenderBundleEncoder",
        "GPUQuerySet",
        "GPUBufferUsage", "GPUMapMode", "GPUTextureUsage", "GPUShaderStage",
        "GPUColorWrite",
        // Wave 8 Window-only native DOM/HTML/Forms/SVG/MathML/XML/CustomElements
        // interfaces (153 interfaces + 3 named constructors `Image`/`Audio`/`Option`)
        // — skipped here so snapshot builds and Workers never stub them.
        "HTMLHtmlElement", "HTMLHeadElement", "HTMLTitleElement", "HTMLBaseElement",
        "HTMLBodyElement", "HTMLDivElement", "HTMLSpanElement", "HTMLParagraphElement",
        "HTMLHeadingElement", "HTMLBRElement", "HTMLHRElement", "HTMLPreElement",
        "HTMLQuoteElement", "HTMLOListElement", "HTMLUListElement", "HTMLDListElement",
        "HTMLLIElement", "HTMLMenuElement", "HTMLDirectoryElement", "HTMLDataElement",
        "HTMLTimeElement", "HTMLModElement", "HTMLPictureElement", "HTMLSourceElement",
        "HTMLTrackElement", "HTMLMapElement", "HTMLAreaElement", "HTMLEmbedElement",
        "HTMLObjectElement", "HTMLParamElement", "HTMLFontElement", "HTMLMarqueeElement",
        "HTMLFrameElement", "HTMLFrameSetElement", "HTMLFencedFrameElement",
        "HTMLGeolocationElement", "HTMLSelectedContentElement", "HTMLUnknownElement",
        "HTMLMetaElement", "HTMLLinkElement", "HTMLStyleElement", "HTMLScriptElement",
        "HTMLDetailsElement", "HTMLDialogElement", "HTMLAnchorElement", "HTMLImageElement",
        "HTMLCanvasElement", "HTMLMediaElement", "HTMLVideoElement", "HTMLAudioElement",
        "HTMLSlotElement", "HTMLFormElement", "HTMLInputElement", "HTMLButtonElement",
        "HTMLSelectElement", "HTMLOptionElement", "HTMLOptGroupElement",
        "HTMLTextAreaElement", "HTMLLabelElement", "HTMLFieldSetElement",
        "HTMLLegendElement", "HTMLDataListElement", "HTMLMeterElement",
        "HTMLProgressElement", "HTMLOutputElement", "HTMLTableElement",
        "HTMLTableCaptionElement", "HTMLTableColElement", "HTMLTableSectionElement",
        "HTMLTableRowElement", "HTMLTableCellElement",
        "Image", "Audio", "Option",
        "MathMLElement", "ValidityState",
        "HTMLFormControlsCollection", "HTMLOptionsCollection", "RadioNodeList",
        "CustomElementRegistry",
        "DOMParser", "XMLSerializer", "XMLDocument", "CDATASection", "ProcessingInstruction",
        "SVGAnimatedString", "SVGGraphicsElement", "SVGGeometryElement",
        "SVGCircleElement", "SVGEllipseElement", "SVGLineElement", "SVGPathElement",
        "SVGPolygonElement", "SVGPolylineElement", "SVGRectElement", "SVGAElement",
        "SVGDefsElement", "SVGForeignObjectElement", "SVGGElement", "SVGImageElement",
        "SVGSVGElement", "SVGSwitchElement", "SVGSymbolElement", "SVGUseElement",
        "SVGTextContentElement", "SVGTextPathElement", "SVGTextPositioningElement",
        "SVGTextElement", "SVGTSpanElement", "SVGGradientElement",
        "SVGLinearGradientElement", "SVGRadialGradientElement", "SVGAnimationElement",
        "SVGAnimateElement", "SVGAnimateMotionElement", "SVGAnimateTransformElement",
        "SVGSetElement", "SVGComponentTransferFunctionElement",
        "SVGFEFuncAElement", "SVGFEFuncBElement", "SVGFEFuncGElement", "SVGFEFuncRElement",
        "SVGClipPathElement", "SVGDescElement", "SVGFilterElement", "SVGMPathElement",
        "SVGMarkerElement", "SVGMaskElement", "SVGMetadataElement", "SVGPatternElement",
        "SVGScriptElement", "SVGStopElement", "SVGStyleElement", "SVGTitleElement",
        "SVGViewElement", "SVGFEBlendElement", "SVGFEColorMatrixElement",
        "SVGFEComponentTransferElement", "SVGFECompositeElement",
        "SVGFEConvolveMatrixElement", "SVGFEDiffuseLightingElement",
        "SVGFEDisplacementMapElement", "SVGFEDistantLightElement",
        "SVGFEDropShadowElement", "SVGFEFloodElement", "SVGFEGaussianBlurElement",
        "SVGFEImageElement", "SVGFEMergeElement", "SVGFEMergeNodeElement",
        "SVGFEMorphologyElement", "SVGFEOffsetElement", "SVGFEPointLightElement",
        "SVGFESpecularLightingElement", "SVGFESpotLightElement", "SVGFETileElement",
        "SVGFETurbulenceElement",
        // Wave 9 native WebIDL interfaces (85 interfaces `425..=509` + `CSS`
        // namespace: Window/Screen/VisualViewport/BarProp/External/Window APIs,
        // full Navigator & WorkerNavigator ecosystem, Workers & ServiceWorker)
        // — skipped here so snapshot builds and Workers never stub them.
        "Window", "Screen", "ScreenOrientation", "VisualViewport", "BarProp",
        "External", "Scheduler", "ReportingObserver", "PressureObserver",
        "PressureRecord", "DocumentPictureInPicture", "InputDeviceCapabilities",
        "TrustedHTML", "TrustedScript", "TrustedScriptURL", "TrustedTypePolicy",
        "TrustedTypePolicyFactory", "EventCounts", "Notification", "IdleDetector",
        "EyeDropper", "ViewTransition", "PaymentRequest", "PaymentResponse",
        "PaymentRequestUpdateEvent", "PaymentMethodChangeEvent", "LaunchQueue",
        "Viewport", "CrashReportContext", "CSS",
        "Navigator", "WorkerNavigator", "NavigatorUAData",
        "PluginArray", "Plugin", "MimeTypeArray", "MimeType",
        "Permissions", "PermissionStatus",
        "Geolocation", "GeolocationPosition", "GeolocationCoordinates",
        "GeolocationPositionError", "Clipboard", "BatteryManager",
        "NetworkInformation", "UserActivation", "LockManager", "Lock",
        "WakeLock", "WakeLockSentinel", "Credential", "CredentialsContainer",
        "PublicKeyCredential", "AuthenticatorResponse",
        "AuthenticatorAttestationResponse", "AuthenticatorAssertionResponse",
        "IdentityCredential", "IdentityProvider", "Keyboard", "KeyboardLayoutMap",
        "VirtualKeyboard", "DevicePosture", "WindowControlsOverlay", "Scheduling",
        "NavigatorManagedData", "Ink", "NavigatorLogin",
        "Bluetooth", "USB", "HID", "Serial", "XRSystem", "Gamepad",
        "MediaKeySystemAccess", "MediaKeys", "MediaKeySession",
        "Worker", "SharedWorker", "WorkerGlobalScope", "DedicatedWorkerGlobalScope",
        "SharedWorkerGlobalScope", "WorkerLocation",
        "ServiceWorker", "ServiceWorkerContainer", "ServiceWorkerRegistration",
    ]);
    for (const name of _rest) {
        if (!(name in globalThis)) {
            // Lowercase IDL identifiers are properties/functions in the
            // Web spec (structuredClone, queueMicrotask, getComputedStyle,
            // customElements, devicePixelRatio, etc.). Real Chrome
            // exposes them as Window globals — calling `new` on a
            // function throws `TypeError: X is not a constructor`,
            // NOT `Illegal constructor`. An earlier stub threw the wrong
            // error message here, which differs from real Chrome.
            // Skip stubbing them as classes; if they aren't installed
            // by a later bootstrap (e.g. structured_clone.js), they
            // remain undefined and `typeof X === "undefined"` matches
            // what a hardened production page sees on Chrome without
            // the relevant feature.
            const first = name.charCodeAt(0);
            const isUpper = first >= 65 && first <= 90;
            if (!isUpper) continue;
            if (_realImplLater.has(name)) continue;
            _define(name, _stub(name));
        }
    }

    // ---- Event handlers (120, Window-only — Workers expose their own on* slots natively) ----
    const _isWorker = typeof globalThis.WorkerGlobalScope === "function"
        && globalThis instanceof globalThis.WorkerGlobalScope;
    if (!_isWorker) {
        for (const _h of [
            "onabort", "onafterprint", "onanimationcancel", "onanimationend",
            "onanimationiteration", "onanimationstart", "onappinstalled", "onauxclick",
            "onbeforeinput", "onbeforeinstallprompt", "onbeforematch", "onbeforeprint",
            "onbeforetoggle", "onbeforeunload", "onbeforexrselect", "onblur",
            "oncancel", "oncanplay", "oncanplaythrough", "onchange",
            "onclick", "onclose", "oncommand", "oncontentvisibilityautostatechange",
            "oncontextlost", "oncontextmenu", "oncontextrestored", "oncuechange",
            "ondblclick", "ondrag", "ondragend", "ondragenter",
            "ondragleave", "ondragover", "ondragstart", "ondrop",
            "ondurationchange", "onemptied", "onended", "onfocus",
            "onformdata", "ongamepadconnected", "ongamepaddisconnected", "ongotpointercapture",
            "onhashchange", "oninput", "oninvalid", "onkeydown",
            "onkeypress", "onkeyup", "onlanguagechange", "onload",
            "onloadeddata", "onloadedmetadata", "onloadstart", "onlostpointercapture",
            "onmessage", "onmessageerror", "onmousedown", "onmouseenter",
            "onmouseleave", "onmousemove", "onmouseout", "onmouseover",
            "onmouseup", "onmousewheel", "onoffline", "ononline",
            "onpagehide", "onpagereveal", "onpageshow", "onpageswap",
            "onpause", "onplay", "onplaying", "onpointercancel",
            "onpointerdown", "onpointerenter", "onpointerleave", "onpointermove",
            "onpointerout", "onpointerover", "onpointerrawupdate", "onpointerup", "onpopstate",
            "onprogress", "onratechange", "onrejectionhandled", "onreset",
            "onresize", "onscroll", "onscrollend", "onscrollsnapchange",
            "onscrollsnapchanging", "onsearch", "onsecuritypolicyviolation", "onseeked",
            "onseeking", "onselect", "onselectionchange", "onselectstart",
            "onslotchange", "onstalled", "onstorage", "onsubmit",
            "onsuspend", "ontimeupdate", "ontoggle", "ontransitioncancel",
            "ontransitionend", "ontransitionrun", "ontransitionstart", "onunhandledrejection",
            "onunload", "onvolumechange", "onwaiting", "onwebkitanimationend",
            "onwebkitanimationiteration", "onwebkitanimationstart", "onwebkittransitionend", "onwheel",
        ]) {
            if (!(Object.getOwnPropertyDescriptor(globalThis, _h))) {
                Object.defineProperty(globalThis, _h, {
                    value: null, writable: true, configurable: true, enumerable: true
                });
            }
        }
    }

})(globalThis);
