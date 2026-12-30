import { describe, expect, it } from "vitest";
import type { ExternalFile } from "@/shared/types";
import type { SyncResult } from "@/shared/types/audiosync";
import {
  acceptWithheldMeasurement,
  applyMeasurement,
  applyMeasuredDelay,
  applyAllPendingDelays,
  hasPendingDelay,
  markDelayAsManual,
  pendingDelayCount,
} from "./applyMeasurement";

const MEASURED_AT = "2026-08-28T12:00:00.000Z";

const makeFile = (overrides: Partial<ExternalFile> = {}): ExternalFile => ({
  id: "a1",
  name: "Episode 01.HIN.aac",
  path: "/audio/Episode 01.HIN.aac",
  type: "audio",
  ...overrides,
});

const makeResult = (overrides: Partial<SyncResult> = {}): SyncResult => ({
  videoFile: "Episode 01.mkv",
  audioFile: "Episode 01.HIN.aac",
  delayMs: 87.7,
  delayAtStartMs: null,
  confidence: 0.99,
  driftMsPerS: null,
  totalDriftMs: null,
  hasSignificantDrift: false,
  startDelayMs: null,
  endDelayMs: null,
  windowsUsed: 6,
  windowsTotal: 6,
  error: null,
  elapsedMs: 100,
  primaryFps: 23.976,
  ...overrides,
});

const apply = (file: ExternalFile, result: SyncResult, extra = {}) =>
  applyMeasurement({
    file,
    result,
    trackId: null,
    referenceTrack: 0,
    measuredAt: MEASURED_AT,
    ...extra,
  });

describe("applyMeasurement", () => {
  it("stages the negated, rounded delay rather than writing it", () => {
    const updated = apply(makeFile(), makeResult({ delayMs: 87.7 }));
    expect(updated.pendingDelay).toBe(-0.088);
    expect(updated.delay).toBeUndefined();
    expect(updated.delayProvenance).toBeUndefined();

    const applied = applyMeasuredDelay(updated, null);
    expect(applied.delay).toBe(-0.088);
    expect(applied.delayProvenance).toBe("measured");
    expect(applied.pendingDelay).toBeUndefined();
  });

  it("prefers delayAtStartMs, because --sync applies from t=0", () => {
    const updated = apply(
      makeFile(),
      makeResult({ delayMs: 120, delayAtStartMs: 80, hasSignificantDrift: true }),
    );
    expect(updated.pendingDelay).toBe(-0.08);
  });

  it("stores the metadata the row displays", () => {
    const updated = apply(
      makeFile(),
      makeResult({ delayMs: 87.7, confidence: 0.61, primaryFps: 23.976 }),
    );
    expect(updated.measuredDelay).toMatchObject({
      engineDelayMs: 87.7,
      appliedMs: -88,
      confidence: 0.61,
      referenceTrack: 0,
      primaryFps: 23.976,
      measuredAt: MEASURED_AT,
    });
  });

  it("stages the delay before a cut, and keeps where each cut is for the row's warning", () => {
    const edit = (description: string, check = false) => ({ description, check }) as NonNullable<SyncResult["edits"]>[number];
    const updated = apply(
      makeFile(),
      makeResult({ delayMs: 350, isLikelyCut: true, cutPositionS: 1498.5, cutUncertaintyS: 13.3, edits: [edit("0:24:58.512: the dub is missing 500 ms"), edit("1:04:53.301: the dub is missing 1.000 s", true)] }),
    );
    expect(updated.pendingDelay).toBe(-0.35);
    expect(updated.delay).toBeUndefined();
    expect(updated.measuredDelay).toMatchObject({ isLikelyCut: true, cuts: ["0:24:58.512: the dub is missing 500 ms", "(check) 1:04:53.301: the dub is missing 1.000 s"] });
  });

  it("does not fill in a delay where the offset never settles", () => {
    // No one place accounts for the jump, so no stretch of the film has this delay.
    const updated = apply(makeFile(), makeResult({ delayMs: 87.7, isLikelyCut: true }));
    expect(updated.delay).toBeUndefined();
    expect(updated.delayProvenance).not.toBe("measured");
    // The measurement is still recorded so the row can show its warning.
    expect(updated.measuredDelay?.isLikelyCut).toBe(true);
  });

  it("stages a withheld result when the user explicitly confirms it", () => {
    const updated = apply(makeFile(), makeResult({ delayMs: 87.7, isLikelyCut: true }), {
      allowCut: true,
    });
    expect(updated.pendingDelay).toBe(-0.088);
  });

  it("leaves a hand-typed delay untouched", () => {
    const file = makeFile({ delay: -0.5, delayProvenance: "manual" });
    const updated = apply(file, makeResult({ delayMs: 87.7 }));
    expect(updated.delay).toBe(-0.5);
    expect(updated.delayProvenance).toBe("manual");
  });

  it("offers to replace a hand-typed delay only on an explicit re-measure", () => {
    const file = makeFile({ delay: -0.5, delayProvenance: "manual" });
    const updated = apply(file, makeResult({ delayMs: 87.7 }), { force: true });
    // The typed value still stands until the measurement is applied.
    expect(updated.delay).toBe(-0.5);
    expect(updated.pendingDelay).toBe(-0.088);
    expect(applyMeasuredDelay(updated, null).delay).toBe(-0.088);
  });

  it("writes nothing for a failed measurement", () => {
    const updated = apply(makeFile(), makeResult({ delayMs: null, error: "ffprobe failed" }));
    expect(updated.delay).toBeUndefined();
    expect(updated.measuredDelay?.error).toBe("ffprobe failed");
  });

  it("does not stage a low-confidence result, but still records it", () => {
    // Low confidence means no distinct peak was found, so it's shown but not staged.
    const updated = apply(makeFile(), makeResult({ delayMs: 87.7, confidence: 0.3 }));
    expect(updated.pendingDelay).toBeUndefined();
    expect(updated.measuredDelay?.confidence).toBe(0.3);
    expect(updated.measuredDelay?.engineDelayMs).toBe(87.7);
  });

  it("stages a merely-medium result", () => {
    // The floor rejects noise, not imperfection.
    const updated = apply(makeFile(), makeResult({ delayMs: 87.7, confidence: 0.55 }));
    expect(updated.pendingDelay).toBe(-0.088);
  });

  it("records a rate mismatch without applying any stretch by itself", () => {
    // The stretch is opt-in per row; measuring must not silently enable it.
    const updated = apply(
      makeFile(),
      makeResult({
        delayMs: 87.7,
        isRateMismatch: true,
        rateDiagnosis: {
          driftMsPerS: 1.0,
          speedRatio: 1.0427,
          sourceFps: 23.976,
          targetFps: 25,
          isRateMismatch: true,
          isLikelyCut: false,
          cutPositionS: null,
          cutMagnitudeMs: null,
          explanation: "23.976 to 25 fps conversion",
          correctionRatio: 1.0427,
        },
      }),
    );
    expect(updated.measuredDelay?.isRateMismatch).toBe(true);
    expect(updated.measuredDelay?.correctionRatio).toBe(1.0427);
    expect(updated.stretch).toBeUndefined();
  });
});

describe("acceptWithheldMeasurement", () => {
  // A cut on a frame-rate-converted track: withheld, and carrying the
  // diagnosis the stretch control needs.
  const withheld = () =>
    apply(
      makeFile(),
      makeResult({
        delayMs: 4240.3,
        isLikelyCut: true,
        isRateMismatch: true,
        rateDiagnosis: {
          driftMsPerS: 1.0,
          speedRatio: 1.0427,
          sourceFps: 25,
          targetFps: 23.976,
          isRateMismatch: true,
          isLikelyCut: true,
          cutPositionS: null,
          cutMagnitudeMs: null,
          explanation: "25 to 23.976 fps conversion",
          correctionRatio: 0.959,
        },
      }),
    );

  it("commits the delay rather than staging it", () => {
    const file = withheld();
    expect(file.delay).toBeUndefined();
    expect(file.pendingDelay).toBeUndefined();

    const accepted = acceptWithheldMeasurement(file, null);
    // "Apply anyway" is the agreement; nothing should be left waiting.
    expect(accepted.delay).toBe(-4.24);
    expect(accepted.delayProvenance).toBe("measured");
    expect(accepted.pendingDelay).toBeUndefined();
  });

  it("keeps the stored measurement intact, diagnosis included", () => {
    const file = withheld();
    const accepted = acceptWithheldMeasurement(file, null);
    expect(accepted.measuredDelay).toEqual(file.measuredDelay);
    expect(accepted.measuredDelay?.rateSourceFps).toBe(25);
    expect(accepted.measuredDelay?.rateTargetFps).toBe(23.976);
    expect(accepted.measuredDelay?.correctionRatio).toBe(0.959);
    expect(accepted.measuredDelay?.isLikelyCut).toBe(true);
  });

  it("overrides a hand-typed delay, since the click is explicit", () => {
    const file = withheld();
    const typed = { ...file, delay: 0.5, delayProvenance: "manual" as const };
    expect(acceptWithheldMeasurement(typed, null).delay).toBe(-4.24);
  });

  it("does nothing without a measurement, or for a failed one", () => {
    const bare = makeFile();
    expect(acceptWithheldMeasurement(bare, null)).toBe(bare);
    const failed = apply(makeFile(), makeResult({ delayMs: null, error: "no peak" }));
    expect(acceptWithheldMeasurement(failed, null)).toBe(failed);
  });

  it("works per track", () => {
    const file = applyMeasurement({
      file: makeFile(),
      result: makeResult({ delayMs: 4240.3, isLikelyCut: true }),
      trackId: 2,
      referenceTrack: 0,
      measuredAt: MEASURED_AT,
    });
    const accepted = acceptWithheldMeasurement(file, 2);
    expect(accepted.trackOverrides?.[2]?.delay).toBe(-4.24);
    expect(accepted.trackOverrides?.[2]?.delayProvenance).toBe("measured");
    expect(accepted.trackOverrides?.[2]?.pendingDelay).toBeUndefined();
    expect(accepted.trackOverrides?.[2]?.measuredDelay).toEqual(file.trackOverrides?.[2]?.measuredDelay);
    expect(accepted.delay).toBeUndefined();
  });
});

describe("applyMeasurement, per track", () => {
  it("writes into trackOverrides rather than the file-level delay", () => {
    // main.rs prefers trackOverrides[tid].delay, so per-track values win.
    const updated = applyMeasurement({
      file: makeFile(),
      result: makeResult({ delayMs: 87.7 }),
      trackId: 2,
      referenceTrack: 0,
      measuredAt: MEASURED_AT,
    });
    expect(updated.delay).toBeUndefined();
    expect(updated.trackOverrides?.[2].pendingDelay).toBe(-0.088);
    expect(updated.trackOverrides?.[2].delay).toBeUndefined();

    const applied = applyMeasuredDelay(updated, 2);
    expect(applied.trackOverrides?.[2].delay).toBe(-0.088);
    expect(applied.trackOverrides?.[2].delayProvenance).toBe("measured");
  });

  it("leaves other tracks' overrides alone", () => {
    const file = makeFile({
      trackOverrides: { 1: { delay: -0.2, language: "eng" } },
    });
    const updated = applyMeasurement({
      file,
      result: makeResult({ delayMs: 87.7 }),
      trackId: 2,
      referenceTrack: 0,
      measuredAt: MEASURED_AT,
    });
    expect(updated.trackOverrides?.[1]).toEqual({ delay: -0.2, language: "eng" });
    expect(updated.trackOverrides?.[2].pendingDelay).toBe(-0.088);
  });

  it("respects a hand-typed per-track delay", () => {
    const file = makeFile({
      trackOverrides: { 2: { delay: -0.5, delayProvenance: "manual" } },
    });
    const updated = applyMeasurement({
      file,
      result: makeResult({ delayMs: 87.7 }),
      trackId: 2,
      referenceTrack: 0,
      measuredAt: MEASURED_AT,
    });
    expect(updated.trackOverrides?.[2].delay).toBe(-0.5);
    expect(updated.trackOverrides?.[2].delayProvenance).toBe("manual");
  });

  it("retires a whole-file measurement once the tracks are measured one by one", () => {
    // Left in, the old record would stand in for each track's own in the popup and the row.
    const file = applyMeasurement({ file: makeFile({ delay: 0.1, delayProvenance: "measured" }), result: makeResult(), trackId: null, referenceTrack: 0, measuredAt: MEASURED_AT });
    expect(file.measuredDelay).toBeDefined();

    const updated = applyMeasurement({ file, result: makeResult({ delayMs: 40 }), trackId: 2, referenceTrack: 0, measuredAt: MEASURED_AT });

    expect(updated.measuredDelay).toBeUndefined();
    expect(updated.pendingDelay).toBeUndefined();
    // The file's delay stays: it is what a track without its own still gets.
    expect(updated.delay).toBe(0.1);
    expect(updated.trackOverrides?.[2].pendingDelay).toBe(-0.04);
  });

  it("counts each track's waiting delay, so Apply says how many it fills in", () => {
    let file = makeFile({ tracks: [] });
    for (const [trackId, delayMs] of [[1, 120], [2, -40], [3, 0]] as const) {
      file = applyMeasurement({ file, result: makeResult({ delayMs }), trackId, referenceTrack: 0, measuredAt: MEASURED_AT });
    }
    expect(pendingDelayCount(file)).toBe(3);

    // One track accepted on its own leaves the other two waiting.
    const one = applyMeasuredDelay(file, 2);
    expect(pendingDelayCount(one)).toBe(2);
    expect(one.trackOverrides?.[2].delay).toBe(0.04);
    expect(one.trackOverrides?.[1].delay).toBeUndefined();

    const all = applyAllPendingDelays(file);
    expect(pendingDelayCount(all)).toBe(0);
    expect([1, 2, 3].map((id) => all.trackOverrides?.[id].delay)).toEqual([-0.12, 0.04, 0]);
  });
});

describe("markDelayAsManual", () => {
  it("clears the stale measurement when the user types a delay", () => {
    const file = makeFile({
      delay: -0.088,
      delayProvenance: "measured",
      measuredDelay: {
        engineDelayMs: 87.7,
        appliedMs: -88,
        confidence: 0.99,
        driftMsPerS: null,
        hasSignificantDrift: false,
        isRateMismatch: false,
        isLikelyCut: false,
        correctionRatio: null,
        rateSourceFps: null,
        rateTargetFps: null,
        rateExplanation: null,
        referenceTrack: 0,
        primaryFps: 23.976,
        measuredAt: MEASURED_AT,
        error: null,
      },
    });

    const updated = markDelayAsManual(file, null);

    expect(updated.delayProvenance).toBe("manual");
    expect(updated.measuredDelay).toBeUndefined();
  });

  it("clears a stale per-track measurement", () => {
    const file = makeFile({
      trackOverrides: {
        2: {
          delay: -0.088,
          delayProvenance: "measured",
          measuredDelay: {
            engineDelayMs: 87.7,
            appliedMs: -88,
            confidence: 0.99,
            driftMsPerS: null,
            hasSignificantDrift: false,
            isRateMismatch: false,
            isLikelyCut: false,
            correctionRatio: null,
            rateSourceFps: null,
            rateTargetFps: null,
            rateExplanation: null,
            referenceTrack: 0,
            primaryFps: null,
            measuredAt: MEASURED_AT,
            error: null,
          },
        },
      },
    });

    const updated = markDelayAsManual(file, 2);

    expect(updated.trackOverrides?.[2].delayProvenance).toBe("manual");
    expect(updated.trackOverrides?.[2].measuredDelay).toBeUndefined();
    expect(updated.trackOverrides?.[2].delay).toBe(-0.088);
  });
});

describe("a measurement pass over a mixed set", () => {
  it("leaves manual delays alone while filling the rest", () => {
    const files = [
      makeFile({ id: "manual", delay: -0.5, delayProvenance: "manual" }),
      makeFile({ id: "fresh" }),
      makeFile({ id: "cut" }),
    ];
    const results: Record<string, SyncResult> = {
      manual: makeResult({ delayMs: 87.7 }),
      fresh: makeResult({ delayMs: 87.7 }),
      cut: makeResult({ delayMs: 87.7, isLikelyCut: true }),
    };

    const measured = files.map((file) => apply(file, results[file.id]));

    // Nothing is written yet: measuring only proposes.
    expect(measured[0].delay).toBe(-0.5);
    expect(measured[1].delay).toBeUndefined();
    expect(measured[1].pendingDelay).toBe(-0.088);
    // A cut has nothing to propose.
    expect(measured[2].pendingDelay).toBeUndefined();

    // The manual delay was never staged, so it stays untouched here too.
    const applied = measured.map(applyAllPendingDelays);
    expect(applied[0].delay).toBe(-0.5);
    expect(applied[0].delayProvenance).toBe("manual");
    expect(applied[1].delay).toBe(-0.088);
    expect(applied[2].delay).toBeUndefined();
  });

  it("reports which files are waiting to be accepted", () => {
    // Drives both the Apply button's count and the per-row tick.
    const staged = apply(makeFile(), makeResult({ delayMs: 87.7 }));
    const cut = apply(makeFile(), makeResult({ delayMs: 87.7, isLikelyCut: true }));

    expect(hasPendingDelay(staged)).toBe(true);
    expect(hasPendingDelay(cut)).toBe(false);
    expect(hasPendingDelay(applyAllPendingDelays(staged))).toBe(false);
  });
});

describe("applyMeasurement with a minor slip", () => {
  it("stages the delay before a slip of about a frame, and still records the step", () => {
    const updated = apply(makeFile(), makeResult({ delayMs: 87.7, isLikelyCut: true, isMinorSlip: true, cutMagnitudeMs: 41.7 }));
    expect(updated.pendingDelay).toBeCloseTo(-0.088, 6);
    expect(updated.measuredDelay?.isLikelyCut).toBe(true);
    expect(updated.measuredDelay?.isMinorSlip).toBe(true);
  });

  it("keeps each sample window and how many agree, for the details view", () => {
    const window = { positionS: 12, matched: true, delayMs: 87.7, confidence: 0.99, peakRatio: 90, confirmed: true, waveformRatio: 1200, mix: "me" as const, agrees: true, reason: null };
    const updated = apply(makeFile(), makeResult({ windowDetails: [window], agreeingWindows: 1 }));
    expect(updated.measuredDelay?.windows).toEqual([window]);
    expect(updated.measuredDelay?.agreeingWindows).toBe(1);
  });
});
