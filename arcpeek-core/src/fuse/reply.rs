use fuser::Errno;

/// Function `map_error`.
pub fn map_error(err: crate::error::Error) -> Errno {
    Errno::from_i32((&err).into())
}

/// Function `reply_err`.
pub fn reply_err(reply: impl FnOnce(Errno), err: crate::error::Error) {
    tracing::error!("FUSE error: {}", err);
    reply(map_error(err));
}
