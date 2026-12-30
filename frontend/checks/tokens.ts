// Semantic palette declarations live in CSS. Components consume semantic roles.
export function checkTokens(source: string) {
  const literal = /#[\da-f]{3,8}\b|\b(?:rgba?|hsla?|oklch|oklab|color)\s*\(/i;
  const utility = /\b(?:bg|text|border|fill|stroke|ring|outline|shadow|from|to|via)-(?:black|white|(?:slate|gray|zinc|neutral|stone|red|orange|amber|yellow|lime|green|emerald|teal|cyan|sky|blue|indigo|violet|purple|fuchsia|pink|rose)-\d+)\b/;
  const code = source.replace(/^\s*\/\/.*$/gm, "");
  const hit = code.match(literal) ?? code.match(utility);
  if (hit) throw Error("Use semantic tokens instead of " + hit[0]);
}
