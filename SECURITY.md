# Security Policy

This branch currently contains specifications and Git checks only. Treat future authenticated desktop sessions and tool execution as privileged operations.

## Reporting Vulnerabilities

Please report suspected vulnerabilities privately before opening a public issue.
If the project has not published a dedicated security contact yet, contact the
maintainers through the repository owner channel and include:

- affected version or commit,
- operating system and affected surface,
- reproduction steps,
- impact assessment,
- logs or screenshots with secrets redacted.

Do not include live tokens, passwords, provider keys, private conversation
content, or proprietary workspace files in reports.

## Scope and safeguards

Include the branch name in private reports. Keep operating-system workspace
data, credentials and signing material out of commits and issue attachments.
Use synthetic inputs for verification. Do not expose tokens or raw diagnostics
to the renderer. Confirm authority at execution time, keep privileges narrow
and treat documents, generated HTML and code as untrusted content.

For the original product line, see its [security policy](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/SECURITY.md).
