'use strict';
// The one rule the shell enforces about addresses: the app's own origin is
// exactly http://127.0.0.1:<port>. Nothing else gets the launch secret, and
// the window may load nothing else.

/** Is `url` on the app's own origin? Parsed, never matched as a string. */
function isAppOrigin(url, port) {
  let u;
  try {
    u = new URL(url);
  } catch {
    return false;
  }
  return (
    u.protocol === 'http:' &&
    u.hostname === '127.0.0.1' &&
    u.port === String(port) &&
    u.username === '' &&
    u.password === ''
  );
}

/** Links that may open in the system browser. */
function isExternalWebLink(url) {
  try {
    const u = new URL(url);
    return u.protocol === 'https:' || u.protocol === 'http:';
  } catch {
    return false;
  }
}

module.exports = { isAppOrigin, isExternalWebLink };
