const CHAR_WIDTH = 6.8;
const BASE_CHROME = 46;
const GAUGE_CHROME = 25;
const MIN_MODEL_FOR_GAUGE = 72;
const MIN_MODEL_WIDTH = 24;
const MIN_CHEVRON_WIDTH = 38;

export function modelChipPlan(availableWidth: number | undefined, named: string | undefined, effort: string | undefined) {
  if (!named && !effort) return { showModel: false, showGauge: false, showEffortWord: false, showChevron: true };
  if (availableWidth === undefined) {
    return {
      showModel: Boolean(named),
      showGauge: Boolean(effort),
      showEffortWord: Boolean(effort && !named),
      showChevron: true,
    };
  }
  const modelEst = named ? Math.ceil(named.length * CHAR_WIDTH) : 0;
  const effortEst = effort ? Math.ceil(effort.length * CHAR_WIDTH) : 0;
  const fullNeed = (named ? BASE_CHROME + modelEst : 30) + (effort ? GAUGE_CHROME + 4 + effortEst : 0);
  if (effort && availableWidth >= fullNeed) {
    return { showModel: Boolean(named), showGauge: true, showEffortWord: true, showChevron: true };
  }
  if (effort && (!named || availableWidth >= BASE_CHROME + GAUGE_CHROME + Math.min(modelEst, MIN_MODEL_FOR_GAUGE))) {
    return { showModel: Boolean(named), showGauge: true, showEffortWord: false, showChevron: true };
  }
  if (named && availableWidth >= BASE_CHROME + MIN_MODEL_WIDTH) {
    return { showModel: true, showGauge: false, showEffortWord: false, showChevron: true };
  }
  return {
    showModel: false,
    showGauge: Boolean(!named && effort),
    showEffortWord: false,
    showChevron: availableWidth >= MIN_CHEVRON_WIDTH,
  };
}
