// Proofkin web UI: avatars. Each agent, digital worker, factory agent and squad gets a picture
// of its own: a mirrored 5×5 pattern on a two-color gradient, worked out from its key (an
// agent's endpoint id, which a peer can't choose; a squad's name; a factory agent's publisher
// and name). The same key gives the same picture in every agent's web UI, and a name another
// peer gives itself can't copy it. A machine's mark is drawn the same way from the machine id
// its agents report. app.js draws them (avatar()), the shape and the corner mark from what it
// is (marks). This part is pure: tests/avatars.test.cjs runs it in node.
const avatars = (() => {
  // Hues that keep a white pattern legible, each with the lightness that does it (greens and
  // teals are bright, so they're darker). No yellows (from 41° to 139°): white doesn't show on them.
  const HUES = [
    [0, 54], [14, 50], [24, 50], [145, 36], [160, 36], [175, 36], [190, 40], [205, 46],
    [218, 52], [232, 56], [248, 58], [264, 56], [280, 52], [296, 48], [314, 50], [332, 52],
  ];
  const yellow = (hue) => hue > 40 && hue < 140;

  /** The lightness white stays legible on, for `hue`: its nearest entry's in HUES. */
  function lightness(hue) {
    const distance = (h) => Math.min(Math.abs(h - hue), 360 - Math.abs(h - hue));
    return HUES.reduce((best, entry) => (distance(entry[0]) < distance(best[0]) ? entry : best))[1];
  }

  /** 32 well-mixed bits of `text`: FNV-1a, then MurmurHash3's finalizer. */
  function hash(text) {
    let h = 0x811c9dc5;
    for (let i = 0; i < text.length; i++) {
      h ^= text.charCodeAt(i);
      h = Math.imul(h, 0x01000193);
    }
    h ^= h >>> 16;
    h = Math.imul(h, 0x85ebca6b);
    h ^= h >>> 13;
    h = Math.imul(h, 0xc2b2ae35);
    h ^= h >>> 16;
    return h >>> 0;
  }

  /** Numbers in [0, 1), the same for the same seed (mulberry32). */
  function numbers(seed) {
    let state = seed;
    return () => {
      state = (state + 0x6d2b79f5) | 0;
      let t = Math.imul(state ^ (state >>> 15), 1 | state);
      t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }

  /** How `key`'s avatar looks: the hue and lightness its gradient starts and ends with, and
   * which of its 5×5 cells are filled (row by row), mirrored left to right. */
  function design(key) {
    const next = numbers(hash(String(key)));
    const from = HUES[Math.floor(next() * HUES.length)];
    // The gradient ends 18° to 36° along, away from the yellows: two near hues, never a clash.
    const shift = 18 + Math.floor(next() * 19);
    let hue = (from[0] + shift) % 360;
    if (yellow(hue)) hue = (from[0] - shift + 360) % 360;
    // The three left columns decide it (the right two mirror them). Between 6 and 11 of those
    // 15 cells filled reads as a shape, not a speck or a block.
    let half = [];
    for (let tries = 0; tries < 32; tries++) {
      half = Array.from({ length: 15 }, () => next() < 0.5);
      const filled = half.filter(Boolean).length;
      if (filled >= 6 && filled <= 11) break;
    }
    const cells = [];
    for (let row = 0; row < 5; row++) {
      for (let col = 0; col < 5; col++) cells.push(half[row * 3 + Math.min(col, 4 - col)]);
    }
    return { from, to: [hue, lightness(hue)], cells };
  }

  /** The filled cells as one SVG path in an 8 × 8 view: a square each, the pattern centered.
   * One path, so cells side by side show no seam between them. */
  function glyph(cells) {
    return cells.map((on, i) => on ? `M${1.5 + (i % 5)} ${1.5 + Math.floor(i / 5)}h1v1h-1z` : "")
      .join("");
  }

  // The glyph of each kind's corner mark (#1816), one SVG path in a 12 × 12 view, filled with
  // the even-odd rule (the robot's eyes and mouth are holes): the boss's crown, another
  // person's peer's person, a digital worker's robot, a custom (factory) agent's spark and a
  // squad's group. Your own peers (agents) and machines have none.
  const marks = {
    boss: "M1 3.5 3.9 6.6 6 2l2.1 4.6L11 3.5l-1 5.8H2zM2 10.1h8v1.2H2z",
    other: "M6 1.2a2.4 2.4 0 1 1 0 4.8 2.4 2.4 0 0 1 0-4.8zM1.6 11.4c0-2.9 2-4.7 4.4-4.7s4.4 1.8 4.4 4.7z",
    worker: "M5.4 0.6h1.2v1.9H5.4zM2.8 2.9h6.4a1.6 1.6 0 0 1 1.6 1.6v4.9a1.6 1.6 0 0 1-1.6 1.6H2.8"
      + "a1.6 1.6 0 0 1-1.6-1.6V4.5a1.6 1.6 0 0 1 1.6-1.6zM3.6 5.4h1.7v1.7H3.6zM6.7 5.4h1.7v1.7H6.7z"
      + "M4.3 8.4h3.4v0.9H4.3z",
    factory: "M6 0.6C6.5 3.9 8.1 5.5 11.4 6 8.1 6.5 6.5 8.1 6 11.4 5.5 8.1 3.9 6.5 0.6 6 3.9 5.5 5.5 3.9 6 0.6z",
    squad: "M3.1 1.8a1.9 1.9 0 1 1 0 3.8 1.9 1.9 0 0 1 0-3.8zM8.9 1.8a1.9 1.9 0 1 1 0 3.8 1.9 1.9 0 0 1 0-3.8z"
      + "M0.5 11c0-2.6 1.1-4.3 2.6-4.3s2.6 1.7 2.6 4.3zM6.3 11c0-2.6 1.1-4.3 2.6-4.3s2.6 1.7 2.6 4.3z",
  };

  return { design, glyph, marks };
})();
