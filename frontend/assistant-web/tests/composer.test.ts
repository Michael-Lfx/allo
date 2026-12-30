import { expect, test } from "bun:test";
import { handleFieldKeyDown } from "../src/chat/composer-field";

type FieldKey = Parameters<typeof handleFieldKeyDown>[0];
function press(overrides: Partial<FieldKey> = {}, enterSends = true) {
  let prevented = false;
  let sends = 0;
  const event = {
    key: "Enter",
    preventDefault() { prevented = true; },
    ...overrides,
  } as FieldKey;
  handleFieldKeyDown(event, { enterSends, send() { sends++; } });
  return { prevented, sends };
}

test("IME, Shift+Enter and touch Enter stay with the textarea", () => {
  const native = { prevented: false, sends: 0 };
  expect(press({ nativeEvent: { isComposing: true } as KeyboardEvent })).toEqual(native);
  expect(press({ keyCode: 229 })).toEqual(native);
  expect(press({ shiftKey: true })).toEqual(native);
  expect(press({}, false)).toEqual(native);
});

test("desktop Enter sends once and suppresses repeat newlines", () => {
  expect(press()).toEqual({ prevented: true, sends: 1 });
  expect(press({ repeat: true })).toEqual({ prevented: true, sends: 0 });
});
