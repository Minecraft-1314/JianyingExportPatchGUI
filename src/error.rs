use std::fmt;
use std::io;

#[derive(Debug)]
pub enum Error {
    Usage(String),
    Io { context: String, source: io::Error },
    Pe(String),
    NoTarget(String),
    Validation(String),
    Policy(String),
    Write(String),
    Update(String),
}

impl Error {
    pub fn io(context: impl Into<String>, source: io::Error) -> Self {
        Error::Io {
            context: context.into(),
            source,
        }
    }

    /// 退出码：0 成功；1 用法；2 I/O；3 无目标/无进程；4 校验/不支持；5 写入。
    pub fn exit_code(&self) -> u8 {
        match self {
            Error::Usage(_) => 1,
            Error::Io { .. } => 2,
            Error::Pe(_) | Error::Validation(_) | Error::Policy(_) => 4,
            Error::NoTarget(_) => 3,
            Error::Write(_) => 5,
            Error::Update(_) => 7,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Usage(m) => write!(f, "{m}"),
            Error::Io { context, source } => write!(f, "{context}: {source}"),
            Error::Pe(m) => write!(f, "{m}"),
            Error::NoTarget(m) => write!(f, "{m}"),
            Error::Validation(m) => write!(f, "{m}"),
            Error::Policy(m) => write!(f, "{m}"),
            Error::Write(m) => write!(f, "{m}"),
            Error::Update(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
