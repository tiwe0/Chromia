//! WebIDL inheritance hierarchy, Window-only exposure, and `[NoInterfaceObject]`
//! metadata for [`InterfaceId`] across Waves 1–7.

use super::InterfaceId;

impl InterfaceId {
    /// Direct parent WebIDL interface, if any, within the Waves 1–7 hierarchy.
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
            | Self::GpuUncapturedErrorEvent => Some(Self::Event),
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
            | Self::GpuDevice => Some(Self::EventTarget),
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
            49..=101 | 125..=151 | 172..=174 | 202 | 208..=219 | 221..=236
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
