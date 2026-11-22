# Security policy

## Reporting a vulnerability

Please report security problems privately, not in a public issue.

Use GitHub's private vulnerability reporting: on this repository's page open the **Security**
tab and choose **Report a vulnerability**. That opens a private advisory visible only to you and
the maintainer.

Helpful in a report: the version or commit, what an attacker needs (an account, an app
password, a crafted book file, network position), the steps to reproduce, and what they gain.

This is a small project maintained in spare time. Reports are read and answered as time allows;
there is no bounty.

## Supported versions

Only the latest commit on the default branch is maintained. Fixes are not back-ported.

## Scope notes

- The server is meant to run behind a TLS reverse proxy, with `allowed_origins` set to its
  public URL.
- Book files are treated as untrusted input: problems in parsing EPUB, PDF or CBZ files, or in
  rendering them in the web reader, are in scope.
- KOReader's sync protocol authenticates with the MD5 of the password. App passwords are random
  and separate from the sign-in passphrase for that reason; the MD5 itself is a property of the
  protocol.
- PDF metadata and covers are read by the external programs `pdfinfo` and `pdftoppm`
  (poppler). Vulnerabilities in poppler belong to that project; how this software calls it is
  in scope.
