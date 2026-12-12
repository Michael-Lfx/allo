import { describe, expect, test } from 'bun:test';
import { performance } from 'node:perf_hooks';

import {
  hasTaskkillTreeCall,
  lexicalMask,
  maskRanges,
  productionMask,
  productionText,
  scanEntries,
  testOnlyRanges,
} from './check-process-runtime-boundary.mjs';

// Verbatim reference O(N^2) implementation captured from pre-optimization baseline
// to assert exact character-for-character equivalence on all Rust lexical edge cases.
function refIsIdent(byte) {
  return (
    (byte >= 48 && byte <= 57) ||
    (byte >= 65 && byte <= 90) ||
    (byte >= 97 && byte <= 122) ||
    byte === 95
  );
}

function refReplaceNonNewline(source, start, end) {
  return (
    source.slice(0, start) +
    source.slice(start, end).replace(/[^\r\n]/g, ' ') +
    source.slice(end)
  );
}

function refRawStringEnd(source, index) {
  let cursor = index;
  if (source[cursor] === 'b') cursor += 1;
  if (source[cursor] !== 'r') return null;
  cursor += 1;
  let hashes = 0;
  while (source[cursor] === '#') {
    hashes += 1;
    cursor += 1;
  }
  if (source[cursor] !== '"') return null;
  const terminator = `"${'#'.repeat(hashes)}`;
  const end = source.indexOf(terminator, cursor + 1);
  return end === -1 ? source.length : end + terminator.length;
}

function refQuotedEnd(source, index, quote) {
  let cursor = index + 1;
  while (cursor < source.length) {
    if (source[cursor] === '\\') {
      cursor += 2;
    } else if (source[cursor] === quote) {
      return cursor + 1;
    } else {
      cursor += 1;
    }
  }
  return source.length;
}

function refCharLiteralEnd(source, index) {
  const end = refQuotedEnd(source, index, "'");
  if (end >= source.length || source[end - 1] !== "'") return null;
  const body = source.slice(index + 1, end - 1);
  if (
    body.length === 1 ||
    /^\\(?:[nrt0'"\\]|x[0-9A-Fa-f]{2}|u\{[0-9A-Fa-f_]+\})$/.test(body)
  ) {
    return end;
  }
  return null;
}

function refLexicalMask(source) {
  let output = source;
  let index = 0;
  while (index < source.length) {
    if (source.startsWith('//', index)) {
      const end = source.indexOf('\n', index + 2);
      const stop = end === -1 ? source.length : end;
      output = refReplaceNonNewline(output, index, stop);
      index = stop;
      continue;
    }
    if (source.startsWith('/*', index)) {
      let cursor = index + 2;
      let depth = 1;
      while (cursor < source.length && depth > 0) {
        if (source.startsWith('/*', cursor)) {
          depth += 1;
          cursor += 2;
        } else if (source.startsWith('*/', cursor)) {
          depth -= 1;
          cursor += 2;
        } else {
          cursor += 1;
        }
      }
      output = refReplaceNonNewline(output, index, cursor);
      index = cursor;
      continue;
    }
    const rawEnd = refRawStringEnd(source, index);
    if (rawEnd !== null) {
      output = refReplaceNonNewline(output, index, rawEnd);
      index = rawEnd;
      continue;
    }
    if (source[index] === '"' || source.startsWith('b"', index)) {
      const quote = source[index] === '"' ? index : index + 1;
      const end = refQuotedEnd(source, quote, '"');
      output = refReplaceNonNewline(output, index, end);
      index = end;
      continue;
    }
    if (
      source[index] === "'" &&
      (index === 0 || !refIsIdent(source.charCodeAt(index - 1)))
    ) {
      const end = refCharLiteralEnd(source, index);
      if (end !== null) {
        output = refReplaceNonNewline(output, index, end);
        index = end;
        continue;
      }
    }
    index += 1;
  }
  return output;
}

function refProductionMask(source) {
  const masked = refLexicalMask(source);
  const { ranges } = testOnlyRanges(source);
  let output = masked;
  for (const [start, end] of ranges) {
    output = refReplaceNonNewline(output, start, end);
  }
  return output;
}

function refProductionText(source) {
  const { ranges } = testOnlyRanges(source);
  let output = source;
  for (const [start, end] of ranges) {
    output = refReplaceNonNewline(output, start, end);
  }
  return output;
}

function validBaseEntries() {
  return [
    {
      path: 'crates/agent/nomi-tools/src/lib.rs',
      source:
        '#[cfg(test)]\npub mod persistent_shell;\n#[cfg(test)]\npub mod pty;\n',
    },
    {
      path: 'crates/agent/nomi-tools/src/bash.rs',
      source: 'use nomi_process_runtime::ProcessSupervisor;\n',
    },
    {
      path: 'crates/agent/nomi-tools/src/exec_command.rs',
      source: 'use nomi_process_runtime::ProcessSupervisor;\n',
    },
    {
      path: 'crates/agent/nomi-tools/src/write_stdin.rs',
      source: 'use nomi_process_runtime::ProcessSupervisor;\n',
    },
    {
      path: 'crates/agent/nomi-tools/src/process_store.rs',
      source:
        'use nomi_process_runtime::{ProcessOwner, SessionId, OutputCursor, Transport};\n',
    },
    {
      path: 'crates/agent/nomi-tools/src/pty.rs',
      source: 'fn compatibility_test_helper() {}\n',
    },
    {
      path: 'crates/agent/nomi-tools/src/persistent_shell.rs',
      source: 'fn compatibility_test_helper() {}\n',
    },
    {
      path: 'crates/agent/nomi-tools/Cargo.toml',
      source:
        '[dependencies]\ntokio = "1"\n[dev-dependencies]\nportable-pty = "0.8"\n',
    },
    {
      path: 'crates/shared/nomi-process-runtime/Cargo.toml',
      source: '[dependencies]\ntokio = "1"\n',
    },
  ];
}

describe('process runtime boundary linear-time scanner equivalence', () => {
  const lexicalFixtures = [
    ['empty source', ''],
    ['plain code without maskable tokens', 'fn add(a: i32, b: i32) -> i32 { a + b }\n'],
    [
      'line comments LF and EOF without newline',
      '// leading comment\nlet x = 1; // trailing comment with 中文 and 🚀\nlet y = 2; // EOF no newline',
    ],
    [
      'nested block comments LF and CRLF',
      '/* outer /* inner /* deep */ still outer */ end */\r\nfn ok() {}\r\n/* multi\r\n   line /* nested\r\n   block */ tail */\r\nlet z = 3;\r\n',
    ],
    [
      'unterminated block comment and string at EOF',
      'let a = 1; /* unterminated /* nested',
    ],
    [
      'raw strings, byte raw strings, and raw identifiers',
      [
        'let r#type = r"plain raw string";',
        'let r#match = r#"quote " inside raw"#;',
        'let bytes = br##"nested "# delimiter\nmultiline"##;',
        'let raw_bytes = br"byte raw";',
        'let not_raw = r#ident + br#other;',
        '',
      ].join('\n'),
    ],
    [
      'double-quoted and byte strings with escapes',
      [
        'let a = "escaped \\"quote\\" and \\\\ backslash";',
        'let b = "trailing backslash pair \\\\"; let after = 1;',
        'let c = b"byte \\"string\\" literal";',
        'let d = "multi\r\nline\nstring";',
        'let e = "unterminated \\',
      ].join('\n'),
    ],
    [
      'char literals, escapes, unicode escapes, and lifetimes',
      [
        "fn borrow<'a, 'b: 'a>(s: &'a str, t: &'b str) -> &'static str {",
        "    let c1 = 'x';",
        "    let c2 = '\\'';",
        "    let c3 = '\\\\';",
        "    let c4 = '\\n';",
        "    let c5 = '\\x7f';",
        "    let c6 = '\\u{1f600}';",
        "    let c7 = '\\u{00_41}';",
        "    let emoji_non_char = '😀';",
        "    let empty_quotes = '';",
        "    let ident_prime = foo'bar;",
        '    "ok"',
        '}',
        '',
      ].join('\n'),
    ],
    ['char literal at exact EOF without trailing newline', "let c = 'a'"],
    [
      'many lifetimes with no closing quote',
      "struct S<'a, 'b, 'c, 'd>(&'a str, &'b str, &'c str, &'d str);\n".repeat(40),
    ],
    [
      'cfg(test) modules, functions, cfg(all(...)), and cfg_attr',
      [
        '#[cfg(test)]',
        'mod tests {',
        '    const BRACE: &str = "}";',
        '    fn helper() { libc::kill(-1, 9); }',
        '}',
        '#[cfg(all(test, target_os = "linux"))]',
        'mod unix_tests { fn f() { libc::kqueue(); } }',
        '#[cfg(all(target_os = "windows", test))]',
        'fn win_test() { std::process::Command::new("taskkill").arg("/T"); }',
        '#[cfg(test)]',
        'const CMP: bool = 1 < 2;',
        '#[cfg_attr(test, allow(dead_code))]',
        'fn prod_after_cfg_attr() -> i32 { 42 }',
        '',
      ].join('\n'),
    ],
    [
      'CRLF cfg(test) and mixed comments/strings',
      '#[cfg(test)]\r\nfn test_only() {\r\n    // comment\r\n    let s = "taskkill";\r\n}\r\nfn prod() {\r\n    let x = 1;\r\n}\r\n',
    ],
  ];

  for (const [name, source] of lexicalFixtures) {
    test(`exact character-for-character match: ${name}`, () => {
      const optLex = lexicalMask(source);
      const refLex = refLexicalMask(source);
      expect(optLex).toBe(refLex);
      expect(optLex.length).toBe(source.length);

      const optProdMask = productionMask(source);
      const refProdMask = refProductionMask(source);
      expect(optProdMask).toBe(refProdMask);
      expect(optProdMask.length).toBe(source.length);

      const optProdText = productionText(source);
      const refProdText = refProductionText(source);
      expect(optProdText).toBe(refProdText);
      expect(optProdText.length).toBe(source.length);
    });
  }

  test('hasTaskkillTreeCall matches production string literals and ignores comments/cfg(test)', () => {
    const prodDirect =
      'fn kill() { Command::new("taskkill").args(["/PID", "1", "/T", "/F"]); }\n';
    expect(hasTaskkillTreeCall(productionText(prodDirect))).toBe(
      prodDirect.indexOf('"taskkill"'),
    );

    const prodExeRaw =
      'fn kill() { Command::new(r#"TASKKILL.EXE"#).arg("/t"); }\n';
    expect(hasTaskkillTreeCall(productionText(prodExeRaw))).toBe(
      prodExeRaw.indexOf('r#"TASKKILL.EXE"#'),
    );

    const onlyComment = '// Command::new("taskkill").arg("/T");\nfn ok() {}\n';
    expect(hasTaskkillTreeCall(productionText(onlyComment))).toBeNull();

    const onlyTest =
      '#[cfg(test)]\nfn test_kill() { Command::new("taskkill").arg("/T"); }\n';
    expect(hasTaskkillTreeCall(productionText(onlyTest))).toBeNull();

    const tooFarApart = `fn a() { let _ = "taskkill"; ${' '.repeat(650)} let _ = "/T"; }\n`;
    expect(hasTaskkillTreeCall(productionText(tooFarApart))).toBeNull();

    const unrelated = 'fn clean() { let s = "echo hello"; }\n';
    expect(hasTaskkillTreeCall(productionText(unrelated))).toBeNull();
  });

  test('linear-time scaling on ~200 KB synthetic Rust file with thousands of comments/strings/lifetimes', () => {
    const block = [
      "// synthetic comment with 'a and \"quotes\" and 中文",
      "/* nested /* block */ comment */",
      "fn sample<'a, 'b>(x: &'a str, y: &'b str) -> &'static str {",
      '    const T: &[(&str, &str)] = &[("a", "1"), ("b", "2"), ("c", "3"), ("d", "4")];',
      '    let s = "hello \\"world\\" \\\\ path";',
      '    let r = r#"raw "# payload"#;',
      "    let c = '\\u{1f600}';",
      '    "ok"',
      '}',
      '#[cfg(test)]',
      'fn unit_case() { let _ = ("ignored", "x", "y"); }',
      '',
    ].join('\n');
    const repeats = Math.ceil((200 * 1024) / block.length);
    const largeSource = block.repeat(repeats);
    expect(largeSource.length).toBeGreaterThanOrEqual(200 * 1024);

    // Warm once on a tiny prefix, then verify large 200 KB file runs well within linear budget
    lexicalMask(block);
    const t0 = performance.now();
    const lex = lexicalMask(largeSource);
    const prodMask = productionMask(largeSource);
    const prodText = productionText(largeSource);
    const elapsedMs = performance.now() - t0;

    expect(lex.length).toBe(largeSource.length);
    expect(prodMask.length).toBe(largeSource.length);
    expect(prodText.length).toBe(largeSource.length);
    // Single-block reference equivalence proves repeated output matches
    expect(lex.slice(0, block.length)).toBe(refLexicalMask(block));
    expect(prodMask.slice(0, block.length)).toBe(refProductionMask(block));
    expect(prodText.slice(0, block.length)).toBe(refProductionText(block));
    // O(N^2) on 200 KB with ~11k tokens takes >2s; O(N) completes in ~20ms
    expect(elapsedMs).toBeLessThan(1000);
  });

  test('maskRanges ignores empty, inverted, overlapping, and out-of-bounds ranges without duplicating prefixes', () => {
    const src = 'abc\ndef\r\nghi';
    expect(maskRanges(src, [[5, 5]])).toBe(src);
    expect(maskRanges(src, [[7, 3]])).toBe(src);
    expect(maskRanges(src, [[100, 120]])).toBe(src);
    expect(
      maskRanges(src, [
        [2, 2],
        [1, 5],
        [3, 4],
        [6, 4],
        [4, 8],
        [99, 105],
      ]),
    ).toBe('a  \n   \r\nghi');
    expect(maskRanges(src, [[-5, 2]])).toBe('  c\ndef\r\nghi');
  });
});

describe('process runtime boundary violation firing parity', () => {
  const violationCases = [
    [
      'hand_off',
      'hand-off-allowlist',
      8,
      'fn spawn(cmd: &mut Cmd) { cmd.hand_off(); }\n',
    ],
    [
      'native_pty_system',
      'pty-owner',
      8,
      'fn open() { let _ = native_pty_system(); }\n',
    ],
    [
      'JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE',
      'windows-job-owner',
      8,
      'const FLAGS: u32 = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;\n',
    ],
    [
      'PR_SET_PDEATHSIG',
      'linux-parent-death-owner',
      8,
      'const OPT: i32 = PR_SET_PDEATHSIG;\n',
    ],
    [
      'kqueue',
      'macos-parent-death-owner',
      9,
      'use libc::kqueue as make_kq;\nfn watch() { unsafe { make_kq(); } }\n',
    ],
    [
      'kill(-pid)',
      'unix-group-owner',
      9,
      'use libc::kill;\nfn stop(pid: i32) { unsafe { kill(-pid, 9); } }\n',
    ],
    [
      'taskkill /T /F',
      'windows-tree-kill-owner',
      8,
      'fn stop() { std::process::Command::new("taskkill").args(["/T", "/F"]); }\n',
    ],
  ];

  for (const [label, expectedRule, expectedLine, prodSnippet] of violationCases) {
    test(`catches injected ${label} in production code and preserves line number`, () => {
      const prefix =
        '// 非 ASCII 注释\r\n/* nested /* comment */\r\n*/\r\n#[cfg(test)]\r\nmod tests {\r\n    fn dummy() {}\r\n}\r\n';
      const source = prefix + prodSnippet;
      const violations = scanEntries(
        validBaseEntries().concat({
          path: 'crates/backend/example/src/violator.rs',
          source,
        }),
      );
      const matched = violations.filter((v) => v.rule === expectedRule);
      expect(matched.length).toBeGreaterThanOrEqual(1);
      expect(matched[0].line).toBe(expectedLine);
    });

    test(`ignores ${label} inside cfg(test) and comments`, () => {
      const wrapped = [
        `// ${prodSnippet.replace(/\n/g, ' ')}`,
        `/* ${prodSnippet} */`,
        '#[cfg(test)]',
        'mod tests {',
        prodSnippet,
        '}',
        '',
      ].join('\n');
      const violations = scanEntries(
        validBaseEntries().concat({
          path: 'crates/backend/example/src/clean.rs',
          source: wrapped,
        }),
      );
      expect(violations).toEqual([]);
    });
  }

  test('ignores non-taskkill primitives inside string literals', () => {
    const source = [
      'const DOC: &str = "cmd.hand_off() native_pty_system() JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE PR_SET_PDEATHSIG kqueue() libc::kill(-pid, 9)";',
      'const RAW: &str = r#"command.hand_off(); kill(-1, 9);"#;',
      '',
    ].join('\n');
    const violations = scanEntries(
      validBaseEntries().concat({
        path: 'crates/backend/example/src/strings_only.rs',
        source,
      }),
    );
    expect(violations).toEqual([]);
  });
});
