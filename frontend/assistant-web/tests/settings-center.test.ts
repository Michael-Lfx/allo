import { describe, expect, test } from "bun:test";
import {
  advanceAdvancedEasterEggSequence,
  ADVANCED_EASTER_EGG_INITIAL_SEQUENCE,
  beginInstanceEnroll,
  chooseMicrophone,
  chosenMicrophone,
  createPcmPlayer,
  estimatedServerNow,
  findMicrophone,
  isRecapAudioSpeed,
  isRecapThreshold,
  offeredVersion,
  offlineSettingsRequest,
  setPresentationMode,
  usePresentationMode,
} from "../src/shell/settings/lib/settings-offline";
import { highlightLanguage } from "../src/shell/settings/upgrade-whats-new";

describe("C7 settings center and subsection offline helpers", () => {
  test("recap validators, upgrade helpers, and highlight language selection stay pure", () => {
    expect(isRecapThreshold("short")).toBe(true);
    expect(isRecapThreshold("huge")).toBe(false);
    expect(isRecapAudioSpeed("normal")).toBe(true);
    expect(isRecapAudioSpeed("turbo")).toBe(false);
    expect(
      offeredVersion({
        current: { version: "1.0.0", sha: "abc" },
        latest: { version: "1.1.0" },
        upgradeAvailable: true,
      }),
    ).toBe("1.1.0");
    expect(
      offeredVersion({
        current: { version: "1.1.0", sha: "abc" },
        latest: { version: "1.1.0" },
        upgradeAvailable: false,
      }),
    ).toBeNull();
    expect(estimatedServerNow({ serverNow: 1000, receivedAt: Date.now() })).toBeGreaterThanOrEqual(
      1000,
    );
    expect(highlightLanguage("zh-CN")).toBe("zh");
    expect(highlightLanguage("en-US")).toBe("en");
  });

  test("microphone preference, presentation mode, pcm player, and offline mutations fail closed", async () => {
    const mic = { id: "mic-1", label: "Built-in Mic" };
    chooseMicrophone(mic);
    expect(chosenMicrophone()).toEqual(mic);
    expect(findMicrophone(mic, [mic])).toEqual(mic);
    chooseMicrophone(null);
    expect(chosenMicrophone()).toBeNull();

    setPresentationMode(true);
    expect(usePresentationMode()).toBe(true);
    setPresentationMode(false);
    expect(usePresentationMode()).toBe(false);

    const player = createPcmPlayer();
    expect(player.ahead()).toBe(0);
    player.stop();
    player.close();

    expect(
      advanceAdvancedEasterEggSequence(ADVANCED_EASTER_EGG_INITIAL_SEQUENCE, {}).unlocked,
    ).toBe(false);
    expect((await beginInstanceEnroll()).ok).toBe(false);
    expect((await offlineSettingsRequest("/api/settings", { method: "PUT" })).status).toBe(501);
  });
});
