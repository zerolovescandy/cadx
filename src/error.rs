use serde::Serialize;
use thiserror::Error;

/// Structured error codes returned across CLI and MCP adapters.
#[derive(Debug, Error)]
pub enum CadxError {
    #[error("file not found: {0}")]
    FileNotFound(String),

    #[error("unsupported CAD format: {0}")]
    UnsupportedFormat(String),

    #[error("failed to parse CAD file: {0}")]
    ParseError(String),

    #[error("output file already exists: {0}")]
    OutputExists(String),

    #[error("invalid operation: {0}")]
    InvalidOperation(String),

    #[error("block not found: {0}")]
    BlockNotFound(String),

    #[error("layer not found: {0}")]
    LayerNotFound(String),

    #[error("invalid filter: {0}")]
    InvalidFilter(String),

    #[error("failed to write CAD file: {0}")]
    WriteError(String),

    #[error("I/O error: {0}")]
    IoError(String),
}

impl CadxError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::FileNotFound(_) => "FILE_NOT_FOUND",
            Self::UnsupportedFormat(_) => "UNSUPPORTED_FORMAT",
            Self::ParseError(_) => "PARSE_ERROR",
            Self::OutputExists(_) => "OUTPUT_EXISTS",
            Self::InvalidOperation(_) => "INVALID_OPERATION",
            Self::BlockNotFound(_) => "BLOCK_NOT_FOUND",
            Self::LayerNotFound(_) => "LAYER_NOT_FOUND",
            Self::InvalidFilter(_) => "INVALID_FILTER",
            Self::WriteError(_) => "WRITE_ERROR",
            Self::IoError(_) => "IO_ERROR",
        }
    }

    pub fn hint(&self) -> Option<String> {
        match self {
            Self::FileNotFound(_) => Some(
                "Verify the input file path exists and is readable.".to_string(),
            ),
            Self::UnsupportedFormat(_) => Some(
                "Supported formats are .dwg (R12-R2018+) and .dxf (ASCII/binary).".to_string(),
            ),
            Self::ParseError(_) => Some(
                "Retry with recover mode or inspect if the drawing is truncated/encrypted."
                    .to_string(),
            ),
            Self::OutputExists(_) => Some(
                "Choose a new output path or pass --overwrite (CLI) / overwrite: true (MCP)."
                    .to_string(),
            ),
            Self::BlockNotFound(_) => Some(
                "Run inspect first to list available block definitions in the drawing."
                    .to_string(),
            ),
            Self::LayerNotFound(_) => Some(
                "Run inspect first to list existing layers or create the layer via create_layer."
                    .to_string(),
            ),
            Self::InvalidFilter(_) => Some(
                "Check filter syntax (e.g., bbox as min_x,min_y,max_x,max_y).".to_string(),
            ),
            Self::InvalidOperation(_) | Self::WriteError(_) | Self::IoError(_) => None,
        }
    }

    pub fn to_envelope(&self) -> ErrorEnvelope {
        ErrorEnvelope {
            ok: false,
            error: ErrorPayload {
                code: self.code(),
                message: self.to_string(),
                hint: self.hint(),
            },
        }
    }
}

impl From<std::io::Error> for CadxError {
    fn from(err: std::io::Error) -> Self {
        Self::IoError(err.to_string())
    }
}

#[derive(Debug, Serialize)]
pub struct ErrorPayload {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ErrorEnvelope {
    pub ok: bool,
    pub error: ErrorPayload,
}
