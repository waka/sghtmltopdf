//! [`EngineError`].

/// The errors [`Engine`](super::Engine) returns. `E` is the error type of the
/// [`Sink`](crate::sink::Sink).
#[derive(Debug)]
#[non_exhaustive]
pub enum EngineError<E> {
    /// The sink failed to write.
    Io(E),
    /// The document uses something [`Mode::Streaming`](super::Mode::Streaming) cannot handle. The
    /// message names it and suggests an alternative.
    UnsupportedInStreamingMode(&'static str),
    /// A font given in [`EngineOptions`](super::EngineOptions) could not be loaded, or no usable
    /// font was found at all (no explicit font and no system font).
    Font(String),
    /// The DOM nesting exceeded the limit (256 levels).
    ///
    /// Style computation, layout and drawing all recurse as deep as that, so without stopping
    /// here a stack overflow would take the whole process down.
    DepthLimitExceeded {
        /// The depth reached.
        depth: u32,
        /// The limit.
        limit: u32,
    },
    /// The number of nodes held exceeded the limit (500,000). In
    /// [`Mode::Streaming`](super::Mode::Streaming) only the nodes not yet written count.
    ///
    /// Styles, the box tree and the layout result all pile up in proportion to the node
    /// count, so without stopping here memory would be exhausted.
    NodeLimitExceeded {
        /// The number of nodes held.
        nodes: usize,
        /// The limit.
        limit: usize,
    },
    /// Abandoned because [`EngineOptions::deadline`](super::EngineOptions::deadline) passed.
    TimedOut,
    /// The page-number arithmetic overflowed.
    PageNumberOverflow(&'static str),
    /// Fetching an image, external CSS or the like failed under `--load-media-error-handling abort`.
    MediaLoad(String),
}

impl<E> From<E> for EngineError<E> {
    fn from(e: E) -> Self {
        Self::Io(e)
    }
}

impl<E: std::fmt::Display> std::fmt::Display for EngineError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::UnsupportedInStreamingMode(msg) => write!(f, "{msg}"),
            Self::Font(msg) => write!(f, "{msg}"),
            Self::DepthLimitExceeded { depth, limit } => write!(
                f,
                "the HTML is nested too deeply (depth {depth}, limit {limit}).\n  \
                 Reduce the nesting, or check for a missing closing tag"
            ),
            Self::NodeLimitExceeded { nodes, limit } => write!(
                f,
                "the HTML has too many elements ({nodes} nodes, limit {limit}).\n  \
                 Split the document, or process it incrementally with --streaming"
            ),
            Self::TimedOut => write!(f, "the conversion exceeded the time limit"),
            Self::PageNumberOverflow(msg) => write!(f, "{msg}"),
            Self::MediaLoad(msg) => write!(f, "failed to fetch a resource: {msg}"),
        }
    }
}

impl<E: std::fmt::Debug + std::fmt::Display> std::error::Error for EngineError<E> {}
