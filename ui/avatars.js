// Proofkin web UI: avatars. Each agent, digital worker, factory agent and squad gets a picture
// of its own: a mirrored 5×5 pattern on a two-color gradient, worked out from its key (an
// agent's endpoint id, which a peer can't choose; a squad's name; a factory agent's publisher
// and name). The same key gives the same picture in every agent's web UI, and a name another
// peer gives itself can't copy it. app.js draws it (avatar()), its shape from what it is. This
// part is pure: tests/avatars.test.cjs runs it in node.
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

  return { design, glyph };
})();
