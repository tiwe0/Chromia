//! WebIDL inheritance hierarchy, Window-only exposure, and `[NoInterfaceObject]`
//! metadata for [`InterfaceId`] across Waves 1–9.

use super::InterfaceId;

impl InterfaceId {
    /// Whether a custom element may extend the interface, so that its
    /// constructor is there for `super()` (`[HTMLConstructor]`).
    pub const fn has_html_constructor(self) -> bool {
        matches!(
            self.parent(),
            Some(Self::HtmlElement | Self::HtmlMediaElement)
        ) && !matches!(self, Self::HtmlMediaElement | Self::HtmlUnknownElement)
    }

    /// Direct parent WebIDL interface, if any, within the Waves 1–9 hierarchy.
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
            | Self::CookieChangeEvent
            | Self::WebGlContextEvent
            | Self::FontFaceSetLoadEvent
            | Self::MediaStreamEvent
            | Self::BlobEvent
            | Self::RtcPeerConnectionIceEvent
            | Self::RtcDataChannelEvent
            | Self::RtcTrackEvent
            | Self::RtcErrorEvent
            | Self::GpuUncapturedErrorEvent
            | Self::PaymentRequestUpdateEvent => Some(Self::Event),
            Self::PaymentMethodChangeEvent => Some(Self::PaymentRequestUpdateEvent),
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
            | Self::CookieStore
            | Self::OffscreenCanvas
            | Self::FontFaceSet
            | Self::MediaSource
            | Self::SourceBuffer
            | Self::SourceBufferList
            | Self::MediaStream
            | Self::MediaStreamTrack
            | Self::MediaRecorder
            | Self::MediaDevices
            | Self::RtcDataChannel
            | Self::RtcPeerConnection
            | Self::RtcSctpTransport
            | Self::RtcDtlsTransport
            | Self::RtcIceTransport
            | Self::GpuDevice
            | Self::Window
            | Self::Screen
            | Self::ScreenOrientation
            | Self::VisualViewport
            | Self::DocumentPictureInPicture
            | Self::Notification
            | Self::IdleDetector
            | Self::PaymentRequest
            | Self::PaymentResponse
            | Self::PermissionStatus
            | Self::Clipboard
            | Self::BatteryManager
            | Self::NetworkInformation
            | Self::WakeLockSentinel
            | Self::VirtualKeyboard
            | Self::DevicePosture
            | Self::WindowControlsOverlay
            | Self::NavigatorManagedData
            | Self::Bluetooth
            | Self::Usb
            | Self::Hid
            | Self::Serial
            | Self::XrSystem
            | Self::MediaKeySession
            | Self::Worker
            | Self::SharedWorker
            | Self::WorkerGlobalScope
            | Self::ServiceWorker
            | Self::ServiceWorkerContainer
            | Self::ServiceWorkerRegistration => Some(Self::EventTarget),
            Self::PublicKeyCredential | Self::IdentityCredential => Some(Self::Credential),
            Self::AuthenticatorAttestationResponse | Self::AuthenticatorAssertionResponse => {
                Some(Self::AuthenticatorResponse)
            }
            Self::DedicatedWorkerGlobalScope | Self::SharedWorkerGlobalScope => {
                Some(Self::WorkerGlobalScope)
            }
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
            Self::Text | Self::Comment | Self::ProcessingInstruction => Some(Self::CharacterData),
            Self::CdataSection => Some(Self::Text),
            Self::ShadowRoot => Some(Self::DocumentFragment),
            Self::HtmlElement | Self::SvgElement | Self::MathMlElement => Some(Self::Element),
            Self::HtmlDocument | Self::XmlDocument => Some(Self::Document),
            Self::HtmlFormControlsCollection | Self::HtmlOptionsCollection => {
                Some(Self::HtmlCollection)
            }
            Self::RadioNodeList => Some(Self::NodeList),
            Self::HtmlTemplateElement
            | Self::HtmlIFrameElement
            | Self::HtmlHtmlElement
            | Self::HtmlHeadElement
            | Self::HtmlTitleElement
            | Self::HtmlBaseElement
            | Self::HtmlBodyElement
            | Self::HtmlDivElement
            | Self::HtmlSpanElement
            | Self::HtmlParagraphElement
            | Self::HtmlHeadingElement
            | Self::HtmlBrElement
            | Self::HtmlHrElement
            | Self::HtmlPreElement
            | Self::HtmlQuoteElement
            | Self::HtmlOListElement
            | Self::HtmlUListElement
            | Self::HtmlDListElement
            | Self::HtmlLiElement
            | Self::HtmlMenuElement
            | Self::HtmlDirectoryElement
            | Self::HtmlDataElement
            | Self::HtmlTimeElement
            | Self::HtmlModElement
            | Self::HtmlPictureElement
            | Self::HtmlSourceElement
            | Self::HtmlTrackElement
            | Self::HtmlMapElement
            | Self::HtmlAreaElement
            | Self::HtmlEmbedElement
            | Self::HtmlObjectElement
            | Self::HtmlParamElement
            | Self::HtmlFontElement
            | Self::HtmlMarqueeElement
            | Self::HtmlFrameElement
            | Self::HtmlFrameSetElement
            | Self::HtmlFencedFrameElement
            | Self::HtmlGeolocationElement
            | Self::HtmlSelectedContentElement
            | Self::HtmlUnknownElement
            | Self::HtmlMetaElement
            | Self::HtmlLinkElement
            | Self::HtmlStyleElement
            | Self::HtmlScriptElement
            | Self::HtmlDetailsElement
            | Self::HtmlDialogElement
            | Self::HtmlAnchorElement
            | Self::HtmlImageElement
            | Self::HtmlCanvasElement
            | Self::HtmlMediaElement
            | Self::HtmlSlotElement
            | Self::HtmlFormElement
            | Self::HtmlInputElement
            | Self::HtmlButtonElement
            | Self::HtmlSelectElement
            | Self::HtmlOptionElement
            | Self::HtmlOptGroupElement
            | Self::HtmlTextAreaElement
            | Self::HtmlLabelElement
            | Self::HtmlFieldSetElement
            | Self::HtmlLegendElement
            | Self::HtmlDataListElement
            | Self::HtmlMeterElement
            | Self::HtmlProgressElement
            | Self::HtmlOutputElement
            | Self::HtmlTableElement
            | Self::HtmlTableCaptionElement
            | Self::HtmlTableColElement
            | Self::HtmlTableSectionElement
            | Self::HtmlTableRowElement
            | Self::HtmlTableCellElement => Some(Self::HtmlElement),
            Self::HtmlVideoElement | Self::HtmlAudioElement => Some(Self::HtmlMediaElement),
            Self::SvgGraphicsElement
            | Self::SvgGradientElement
            | Self::SvgAnimationElement
            | Self::SvgComponentTransferFunctionElement
            | Self::SvgClipPathElement
            | Self::SvgDescElement
            | Self::SvgFilterElement
            | Self::SvgMPathElement
            | Self::SvgMarkerElement
            | Self::SvgMaskElement
            | Self::SvgMetadataElement
            | Self::SvgPatternElement
            | Self::SvgScriptElement
            | Self::SvgStopElement
            | Self::SvgStyleElement
            | Self::SvgTitleElement
            | Self::SvgViewElement
            | Self::SvgFEBlendElement
            | Self::SvgFEColorMatrixElement
            | Self::SvgFEComponentTransferElement
            | Self::SvgFECompositeElement
            | Self::SvgFEConvolveMatrixElement
            | Self::SvgFEDiffuseLightingElement
            | Self::SvgFEDisplacementMapElement
            | Self::SvgFEDistantLightElement
            | Self::SvgFEDropShadowElement
            | Self::SvgFEFloodElement
            | Self::SvgFEGaussianBlurElement
            | Self::SvgFEImageElement
            | Self::SvgFEMergeElement
            | Self::SvgFEMergeNodeElement
            | Self::SvgFEMorphologyElement
            | Self::SvgFEOffsetElement
            | Self::SvgFEPointLightElement
            | Self::SvgFESpecularLightingElement
            | Self::SvgFESpotLightElement
            | Self::SvgFETileElement
            | Self::SvgFETurbulenceElement => Some(Self::SvgElement),
            Self::SvgGeometryElement
            | Self::SvgAElement
            | Self::SvgDefsElement
            | Self::SvgForeignObjectElement
            | Self::SvgGElement
            | Self::SvgImageElement
            | Self::SvgSvgElement
            | Self::SvgSwitchElement
            | Self::SvgSymbolElement
            | Self::SvgUseElement
            | Self::SvgTextContentElement => Some(Self::SvgGraphicsElement),
            Self::SvgCircleElement
            | Self::SvgEllipseElement
            | Self::SvgLineElement
            | Self::SvgPathElement
            | Self::SvgPolygonElement
            | Self::SvgPolylineElement
            | Self::SvgRectElement => Some(Self::SvgGeometryElement),
            Self::SvgTextPathElement | Self::SvgTextPositioningElement => {
                Some(Self::SvgTextContentElement)
            }
            Self::SvgTextElement | Self::SvgTSpanElement => Some(Self::SvgTextPositioningElement),
            Self::SvgLinearGradientElement | Self::SvgRadialGradientElement => {
                Some(Self::SvgGradientElement)
            }
            Self::SvgAnimateElement
            | Self::SvgAnimateMotionElement
            | Self::SvgAnimateTransformElement
            | Self::SvgSetElement => Some(Self::SvgAnimationElement),
            Self::SvgFEFuncAElement
            | Self::SvgFEFuncBElement
            | Self::SvgFEFuncGElement
            | Self::SvgFEFuncRElement => Some(Self::SvgComponentTransferFunctionElement),
            Self::WebGlBuffer
            | Self::WebGlFramebuffer
            | Self::WebGlProgram
            | Self::WebGlQuery
            | Self::WebGlRenderbuffer
            | Self::WebGlSampler
            | Self::WebGlShader
            | Self::WebGlSync
            | Self::WebGlTexture
            | Self::WebGlTransformFeedback
            | Self::WebGlVertexArrayObject => Some(Self::WebGlObject),
            Self::InputDeviceInfo => Some(Self::MediaDeviceInfo),
            Self::DocumentTimeline => Some(Self::AnimationTimeline),
            Self::RtcError | Self::GpuPipelineError => Some(Self::DomException),
            Self::GpuValidationError | Self::GpuOutOfMemoryError | Self::GpuInternalError => {
                Some(Self::GpuError)
            }
            _ => None,
        }
    }

    /// Returns `true` iff this interface is `[Exposed=Window]` only and must
    /// NOT be installed into `DedicatedWorkerGlobalScope`.
    pub const fn is_window_only(self) -> bool {
        matches!(
            self as i32,
            49..=101
                | 125..=151
                | 172..=174
                | 202
                | 208..=219
                | 221..=236
                | 272..=430
                | 435..=436
                | 442
                | 445..=454
                | 457..=460
                | 463..=468
                | 473..=492
                | 496..=500
                | 502
                | 507..=508
                | 511..=512
        ) || matches!(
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

    /// Returns `true` iff this interface is `[NoInterfaceObject]` (not exposed
    /// as a constructor property on `globalThis` in Chrome 148, e.g.
    /// `FontFaceSet`, while still instantiated natively for `document.fonts` /
    /// worker `self.fonts`).
    pub const fn is_no_interface_object(self) -> bool {
        matches!(self, Self::FontFaceSet)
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
