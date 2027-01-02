// Set length, number of tracks and time per track: two of them decide the third.

/** Which two count after `name` was typed: the one typed longest ago is worked out from the others. */
export const touch = (given, name) => [...given.filter((g) => g !== name), name].slice(-2);

const USUAL = 300;

/**
 * `each` null means whole tracks; their mean length `mean` stands in for it and cannot be worked out.
 * Gives the values to show. NaN never comes out; a missing value is null.
 */
export function lengths({ minutes, tracks, each, given }, mean) {
  const usual = mean >= 30 ? mean : USUAL;
  const count = (time) => (minutes > 0 ? Math.max(1, Math.round((minutes * 60) / time)) : null);
  const long = (time) => (tracks > 0 ? Math.round((tracks * time) / 6) / 10 : null);
  if (each === null) {
    return given.at(-1) === 'tracks' || !given.includes('minutes') && given.includes('tracks')
      ? { minutes: long(usual), tracks, each: null, worked: 'minutes' }
      : { minutes, tracks: count(usual), each: null, worked: 'tracks' };
  }
  if (!given.includes('each')) {
    const time = minutes > 0 && tracks > 0 ? Math.max(10, Math.round((minutes * 60) / tracks)) : each;
    return { minutes, tracks, each: time, worked: 'each' };
  }
  return given.includes('tracks')
    ? { minutes: long(each), tracks, each, worked: 'minutes' }
    : { minutes, tracks: count(each), each, worked: 'tracks' };
}

/** "3:00" or "3" minutes to seconds; null when it is neither, or under ten seconds. */
export function seconds(text) {
  const match = /^\s*(\d{1,3})(?::([0-5]?\d))?\s*$/.exec(text);
  if (!match) return null;
  const value = Number(match[1]) * 60 + Number(match[2] ?? 0);
  return value >= 10 ? value : null;
}
