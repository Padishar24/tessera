# Security Policy

## Supported versions

Only the latest release receives security fixes.

## Reporting a vulnerability

Please do **not** open a public issue. Report it privately through
[GitHub's private vulnerability reporting](https://github.com/Padishar24/tessera/security/advisories/new)
instead. You will get an answer within a few days.

## The control pipe

`tesserac`, the settings window and your own scripts control the running Tessera through a
named pipe, `\\.\pipe\tessera-<session>`. Only processes of the same user session on the same
computer can connect (remote clients are rejected, and clients check that the pipe belongs to
their session). Anything that can connect can do what a shortcut can, including the action
`exec`, which starts a program, and can read the window titles that `query state` and
`subscribe` report. That is no more than a program running as you could do anyway, but keep
it in mind before you run a script that talks to the pipe.

## Verifying downloads

Every release zip is built by GitHub Actions from the tagged commit and carries a build
provenance attestation. With the [GitHub CLI](https://cli.github.com) you can check that a
download really comes from this repository:

```bash
gh attestation verify tessera-vX.Y.Z-x64.zip --repo Padishar24/tessera
```

Attestations exist from v1.0.24 on. Each zip also has a `.sha256` file next to it in the release.
