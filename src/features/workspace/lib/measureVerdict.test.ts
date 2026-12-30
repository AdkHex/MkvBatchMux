import { describe, expect, it } from "vitest";
import type { ExternalFile, MeasuredDelay } from "@/shared/types";
import { buildMeasuredDelay } from "./applyMeasurement";
import { ANOTHER_VIDEO, isMeasuredAgainstAnother, isWithheld, measureFindings, measureOutcome, measureStatus, measuredAgainstAnother } from "./measureVerdict";

const m = (overrides: Partial<MeasuredDelay> = {}): MeasuredDelay => ({
  engineDelayMs: -1312,
  appliedMs: 1312,
  confidence: 0.96,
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
  measuredAt: "2026-09-30T12:00:00.000Z",
  error: null,
  ...overrides,
});

const file = (measuredDelay?: MeasuredDelay, extra: Partial<ExternalFile> = {}): ExternalFile => ({
  id: "a",
  name: "Goblin.S01E01.Hindi.eac3",
  path: "/d/Goblin.S01E01.Hindi.eac3",
  type: "audio",
  measuredDelay,
  ...extra,
});

describe("measureStatus", () => {
  it("says Ready before a measurement, Measured while it waits, Applied after", () => {
    expect(measureStatus(undefined, { pending: false })).toEqual({ s: "ready", text: "Ready" });
    expect(measureStatus(m(), { pending: true })).toEqual({ s: "ok", text: "Measured" });
    expect(measureStatus(m(), { pending: false })).toEqual({ s: "ok", text: "Applied" });
  });

  it("puts a failure above everything", () => {
    expect(measureStatus(m({ error: "No audio stream", isLikelyCut: true }), { pending: false })).toEqual({ s: "bad", text: "Failed" });
  });

  it("ranks a cut above a weak match, as the old badges did", () => {
    expect(measureStatus(m({ isLikelyCut: true, confidence: 0.3 }), { pending: false }).text).toBe("Different cut");
    expect(measureStatus(m({ confidence: 0.43 }), { pending: false }).text).toBe("Weak match");
  });

  it("says minor cuts by how many, and a scene as a different cut", () => {
    const minor = m({ isLikelyCut: true, isMinorCuts: true, cutCount: 2, largestCutMs: 1000, cutPositionS: 612 });
    expect(measureStatus(minor, { pending: false })).toEqual({ s: "warn", text: "2 minor cuts" });
    expect(measureStatus(m({ isLikelyCut: true, isMinorCuts: true, cutCount: 1, largestCutMs: 500 }), { pending: false }).text).toBe("Minor cut");
    const finding = measureFindings(minor)[0];
    expect(finding.line).toBe("2 small cuts, the largest 1.00 s, the first at 0:10:12.000. The delay is right up to there. Fix minor cuts mends them.");
    expect(finding.fix).toContain("without re-encoding");
    // A warning, not a refusal: the delay is right up to the first cut.
    expect(isWithheld(minor)).toBe(false);
    expect(measureFindings(minor).some((f) => f.word === "Different cut")).toBe(false);
    expect(measureStatus(m({ isLikelyCut: true, cutPositionS: 612, cutMagnitudeMs: -42000 }), { pending: false }).text).toBe("Different cut");
  });

  it("lists minor cuts from the timeline as minor cuts, with where each is", () => {
    const edit = (index: number, videoS: number, sizeMs: number) => ({
      index, kind: "missing" as const, severity: "minor" as const, videoS, videoEndS: videoS + sizeMs / 1000, dubS: videoS, dubEndS: videoS, jumpMs: -sizeMs, sizeMs,
      missingS: sizeMs / 1000, extraS: 0, frames: 12, uncertaintyS: 0.01, offsetBeforeMs: 0, offsetAfterMs: -sizeMs, shortestStretchS: 300, check: false,
      description: `${index}: the dub is missing ${sizeMs / 1000} s of the video`,
    });
    const scan = {
      scannedAt: "", error: null, startOffsetMs: -1312, unverified: [], tailS: 0, videoFps: 23.976, dubRate: 23.976, speed: 1, rateConfirmed: true, dubUsedShare: 0.99, videoDurationS: 2600, description: null,
      cuts: [{ atS: 612, jumpMs: -500, missingS: 0.5, uncertaintyS: 0.01, offsetAfterMs: -1812 }, { atS: 1300, jumpMs: -500, missingS: 0.5, uncertaintyS: 0.01, offsetAfterMs: -2312 }],
      edits: [edit(1, 612, 500), edit(2, 1300, 500)],
    };
    const findings = measureFindings(m({ isLikelyCut: true, isMinorCuts: true, cutCount: 2, largestCutMs: 500, method: "timeline", timeline: scan }));
    expect(findings[0].word).toBe("2 minor cuts");
    expect(findings[0].list).toEqual(["1: the dub is missing 0.5 s of the video", "2: the dub is missing 0.5 s of the video"]);
    // The same edits without the engine calling them minor are a different cut's.
    expect(measureFindings(m({ isLikelyCut: true, method: "timeline", timeline: scan }))[0].word).toBe("2 edits");
    expect(measureOutcome([file(m({ isLikelyCut: true, isMinorCuts: true, cutCount: 2, largestCutMs: 500, method: "timeline", timeline: scan }))]).parts).toEqual(["0 measured", "1 with minor cuts"]);
  });

  it("calls a delay over five minutes implausible, not a cut", () => {
    expect(measureStatus(m({ engineDelayMs: 400_000, isLikelyCut: true }), { pending: false }).text).toBe("Implausible");
  });

  it("names a frame-rate conversion by its two rates", () => {
    expect(measureStatus(m({ isRateMismatch: true, rateSourceFps: 25, rateTargetFps: 23.976 }), { pending: true }).text).toBe("25 → 23.976 fps");
  });

  it("flags a measurement taken against another reference track", () => {
    expect(measureStatus(m(), { pending: true, currentReferenceTrack: 1 }).text).toBe("Reference changed");
  });
});

describe("measureFindings", () => {
  it("places a cut on the timeline when the engine found where", () => {
    const [cut] = measureFindings(m({ isLikelyCut: true, cutPositionS: 2467, cutMagnitudeMs: 12480 }));
    expect(cut.word).toBe("Different cut");
    expect(cut.line).toContain("12.480 s");
    expect(cut.line).toContain("41:07");
    expect(cut.line).toContain("The delay is right up to there");
  });

  it("lists every cut the samples found, and says the place is approximate", () => {
    const [cut] = measureFindings(m({ isLikelyCut: true, cutPositionS: 2707.03, cutUncertaintyS: 13.8, cutMagnitudeMs: -45000, cuts: ["first", "second"] }));
    expect(cut.line).toBe("The offset jumps by 45.000 s at about 0:45:07. The delay is right up to there, not after. The first of 2 cuts.");
    expect(cut.list).toEqual(["first", "second"]);
  });

  it("says a frame-rate conversion as well as a cut, and a weak match as well as one", () => {
    const words = (measured: MeasuredDelay) => measureFindings(measured).map((finding) => finding.word);
    expect(words(m({ isLikelyCut: true, cutPositionS: 2996, isRateMismatch: true, rateSourceFps: 24, rateTargetFps: 23.976 }))).toEqual(["Different cut", "24 → 23.976 fps"]);
    const weak = m({ isLikelyCut: true, cutPositionS: 2996, confidence: 0.3 });
    expect(words(weak)).toEqual(["Different cut", "Weak match"]);
    expect(measureFindings(weak)[0].line).toContain("Not filled in.");
  });

  it("says a clean timeline scan found no cuts", () => {
    const scan = {
      scannedAt: "x", error: null, startOffsetMs: -1312, cuts: [], unverified: [], tailS: 0,
      videoFps: 23.976, dubRate: 23.976, speed: 1, rateConfirmed: true, dubUsedShare: 1, videoDurationS: 4000, description: null,
    };
    expect(measureFindings(m({ timeline: scan }))).toMatchObject([{ tone: "ok", word: "No cuts", line: "The dub follows the video in one piece." }]);
  });
});

describe("isWithheld", () => {
  it("holds back weak matches, implausible offsets and ones that never settle, never failures or a placed cut", () => {
    expect(isWithheld(m({ isLikelyCut: true }))).toBe(true);
    expect(isWithheld(m({ isLikelyCut: true, cutPositionS: 2467 }))).toBe(false);
    expect(isWithheld(m({ confidence: 0.2 }))).toBe(true);
    expect(isWithheld(m({ engineDelayMs: 301_000 }))).toBe(true);
    expect(isWithheld(m({ error: "x" }))).toBe(false);
    expect(isWithheld(m())).toBe(false);
  });
});

describe("measureOutcome", () => {
  it("counts each file once, by its most serious finding", () => {
    const outcome = measureOutcome([
      file(m()),
      file(m()),
      file(m({ isLikelyCut: true, confidence: 0.3 })),
      file(m({ error: "No audio stream" })),
      file(undefined),
    ]);
    expect(outcome.parts).toEqual(["2 measured", "1 different cut", "1 failed"]);
    expect(outcome.tone).toBe("warn");
    expect(outcome.problems).toBe(2);
  });

  it("reads per-track measurements of a multi-track file", () => {
    const outcome = measureOutcome([file(undefined, { trackOverrides: { 1: { measuredDelay: m() }, 2: { measuredDelay: m() } } })]);
    expect(outcome.parts).toEqual(["2 measured"]);
    expect(outcome.tone).toBe("ok");
  });
});

describe("a minor slip", () => {
  const slip = m({ isLikelyCut: true, isMinorSlip: true, cutPositionS: 3723.5, cutMagnitudeMs: 41.7 });

  it("is reported as a slip, not a different cut, and does not hold the delay back", () => {
    const words = measureFindings(slip).map((finding) => finding.word);
    expect(words).toContain("Minor slip");
    expect(words).not.toContain("Different cut");
    expect(isWithheld(slip)).toBe(false);
    expect(measureStatus(slip, { pending: true }).text).toBe("Minor slip");
  });

  it("says where it is and that the delay was filled in", () => {
    const finding = measureFindings(slip).find((f) => f.word === "Minor slip");
    expect(finding?.line).toBe("The offset moves by 42 ms at 1:02:03.500, about a frame. Delay filled in.");
  });

  it("leaves a real cut a different cut", () => {
    expect(measureStatus(m({ isLikelyCut: true, isMinorSlip: false, cutPositionS: 3723.5, cutMagnitudeMs: 3000 }), { pending: true }).text).toBe("Different cut");
  });
});

describe("a measurement against another video", () => {
  const e01 = { path: "D:\\Shows\\Goblin.S01E01.mkv", name: "Goblin.S01E01.mkv" };
  const e02 = { path: "D:\\Shows\\Goblin.S01E02.mkv", name: "Goblin.S01E02.mkv" };

  it("is recorded from the engine's result and told apart when the pairing moved", () => {
    const stored = buildMeasuredDelay(
      { videoFile: "Goblin.S01E01.mkv", audioFile: "a", primaryPath: e01.path, delayMs: -1312, delayAtStartMs: null, confidence: 0.96, driftMsPerS: null, totalDriftMs: null, hasSignificantDrift: false, startDelayMs: null, endDelayMs: null, windowsUsed: 6, windowsTotal: 6, error: null, elapsedMs: 1 },
      0,
      "2026-11-23T10:00:00.000Z",
    );
    expect([stored.videoPath, stored.videoFile]).toEqual([e01.path, "Goblin.S01E01.mkv"]);
    expect(measuredAgainstAnother(stored, e01)).toBe(false);
    // The same path in another spelling is the same video.
    expect(measuredAgainstAnother(stored, { ...e01, path: "d:/shows/goblin.s01e01.mkv" })).toBe(false);
    expect(measuredAgainstAnother(stored, e02)).toBe(true);
    // By name alone when that is all there is; records from before either are taken as current.
    expect(measuredAgainstAnother({ videoFile: "Goblin.S01E01.mkv" }, e02)).toBe(true);
    expect(measuredAgainstAnother({}, e02)).toBe(false);
    expect(isMeasuredAgainstAnother(file(m({ videoPath: e01.path })), e02)).toBe(true);
  });

  it("is the row's status, ahead of everything else, and is not offered for Apply", () => {
    const stale = m({ videoPath: e01.path, isLikelyCut: true });
    expect(measureStatus(stale, { pending: true, currentVideo: e02 })).toEqual({ s: "warn", text: ANOTHER_VIDEO });
    expect(measureFindings(stale, undefined, e02)[0].line).toBe("Measured against Goblin.S01E01.mkv; this row's video is Goblin.S01E02.mkv. Not used.");
    expect(measureStatus(m({ videoPath: e01.path }), { pending: true, currentVideo: e01 })).toEqual({ s: "ok", text: "Measured" });
    expect(measureOutcome([file(m({ videoPath: e01.path }))], () => e02).parts).toEqual(["0 measured", "1 measured against another video"]);
  });
});

