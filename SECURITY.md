# Security policy

## Supported versions

Assembly Pro Engine has not reached 1.0. Security fixes go into the latest release only.

## Reporting a vulnerability

Please do not open a public issue for a security problem.

Report it privately through GitHub's "Report a vulnerability" button on the Security tab of this
repository, or by email to security@assemblypro.app. Include:

- what is affected (command, file format, codec, MCP tool) and the version or commit,
- steps or a file that reproduces it,
- what an attacker could do with it.

We aim to acknowledge a report within 3 working days and to agree on a fix and disclosure date with
you. We credit reporters who want to be credited.

## Scope

The engine reads untrusted media and project files, so parser and decoder bugs (crashes, hangs,
out-of-bounds reads, unbounded memory) are in scope. So is anything that lets a project file or an
MCP request read or write files outside what the user asked for, or run code.

## Pages

Graphics are HTML pages the engine renders. A page can read files on your computer and load web
addresses, like a program you run. Only render pages you or your agent wrote, or pages you trust.
