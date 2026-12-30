import { expect, test } from "bun:test";
import { clampTextareaHeight, handleFieldKeyDown, TEXTAREA_MAX_HEIGHT } from "../src/chat/composer-field";

type FieldKey = Parameters<typeof handleFieldKeyDown>[0];
type FieldOptions = Parameters<typeof handleFieldKeyDown>[1] & { composing?: boolean };
function press(overrides: Partial<FieldKey> = {}, enterSends = true, extra: Partial<FieldOptions> = {}) {
  let prevented = false;
  let sends = 0;
  const event = {
    key: "Enter",
    preventDefault() { prevented = true; },
    ...overrides,
  } as FieldKey;
  handleFieldKeyDown(event, { enterSends, send() { sends++; }, ...extra } as Parameters<typeof handleFieldKeyDown>[1]);
  return { prevented, sends };
}

test("IME, Shift+Enter and touch Enter stay with the textarea", () => {
  const native = { prevented: false, sends: 0 };
  expect(press({ nativeEvent: { isComposing: true } as KeyboardEvent })).toEqual(native);
  expect(press({ keyCode: 229 })).toEqual(native);
  expect(press({}, true, { composing: true })).toEqual(native);
  expect(press({ shiftKey: true })).toEqual(native);
  expect(press({}, false)).toEqual(native);
});

test("desktop Enter sends once after composition ends and suppresses repeat newlines", () => {
  expect(press({}, true, { composing: false })).toEqual({ prevented: true, sends: 1 });
  expect(press({ repeat: true })).toEqual({ prevented: true, sends: 0 });
});

test("clampTextareaHeight grows to cap, scrolls past cap, and shrinks back", () => {
  const el = {
    scrollHeight: 60,
    style: { height: "", overflowY: "" },
  } as unknown as HTMLTextAreaElement;
  clampTextareaHeight(el);
  expect(el.style.height).toBe("60px");
  expect(el.style.overflowY).toBe("hidden");

  Object.defineProperty(el, "scrollHeight", { value: TEXTAREA_MAX_HEIGHT + 80, configurable: true });
  clampTextareaHeight(el);
  expect(el.style.height).toBe(`${TEXTAREA_MAX_HEIGHT}px`);
  expect(el.style.overflowY).toBe("auto");

  Object.defineProperty(el, "scrollHeight", { value: 20, configurable: true });
  clampTextareaHeight(el, 120);
  expect(el.style.height).toBe("20px");
  expect(el.style.overflowY).toBe("hidden");
});
