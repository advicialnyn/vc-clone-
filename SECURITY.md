# Security policy

## Report a vulnerability

Please do not open a public issue. Use
[**Report a vulnerability**](https://github.com/tarpetos/mimvox/security/advisories/new): only the maintainer sees it.
Say which version and system you use, how to repeat the problem, and what an attacker gains.

One person maintains Mimvox, so there is no fixed time for an answer. There is no bug bounty.

## Supported versions

Only the [latest release](https://github.com/tarpetos/mimvox/releases/latest) gets fixes.

## What counts

For example:

- the local API or the MCP server lets in a program, a web page or a computer that has no token;
- a computer that helps another Mimvox lets in one that does not have its code, or shows it more than the port;
- the server that tells two such computers each other's address gets a code, a text or speech;
- the app installs an update, a module or a model that was tampered with;
- a file you open (audio, video, a book, a voice) runs code or writes outside Mimvox's folders.

A voice used without consent or to deceive is not a vulnerability: use
[Report misuse](https://github.com/tarpetos/mimvox/issues/new?template=misuse_report.yml).
