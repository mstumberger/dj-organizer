// The bands of a waveform. They differ in brightness too, so that they can be told apart with
// red-green colour blindness: low is dark, mid is bright, high is nearly white.
export const WAVE_COLORS = { low: '#3b6fd6', mid: '#e69f00', high: '#f4f4f4' };

// Loud music fills all three bands. Each is drawn inside the one below it, and quiet parts are
// drawn smaller, so that all colours and the breaks stay visible.
const INSIDE = [1, 0.7, 0.4];

/** Heights from 0 to 1 of the low, mid and high band, from their levels 0 to 255. */
export const bandHeights = (levels) => levels.map((v, i) => INSIDE[i] * (v / 255) ** 1.6);
/** Tallest first, so that none hides another. */
export const drawOrder = (heights) => [0, 1, 2].sort((a, b) => heights[b] - heights[a]);
