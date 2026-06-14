/// Function `map_error`.
pub fn map_error(err: crate::error::Error) -> libc::c_int {
    (&err).into()
}

/// Function `reply_err`.
pub fn reply_err(reply: impl FnOnce(libc::c_int), err: crate::error::Error) {
    tracing::error!("FUSE error: {}", err);
    reply(map_error(err));
}
