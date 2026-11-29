import { Platform, Pressable, StyleSheet, Text, View } from 'react-native';

import { agentLabel } from '@shared/agents/catalog';
import { AgentIcon, Icon } from '@/ui/Icon';
import { fonts, type Palette, useColors, useStyles } from '@/ui/theme';
import { useT } from '@/i18n';

const CHAR_WIDTH = 6.4;
const BASE_CHROME = 46;
const GAUGE_CHROME = 24;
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

/**
 * The model and its effort in one chip, as on the Mac, such as "Opus 5.5 · ◔ High"; the effort's word drops
 * first when tight, then its gauge, then the model's name shortens with ellipsis. With neither said yet it names the agent.
 */
export function ModelChip({
  provider,
  model,
  effort,
  availableWidth,
  disabled,
  onPress,
}: {
  provider: string;
  model: string | undefined;
  effort: string | undefined;
  availableWidth?: number;
  disabled?: boolean;
  onPress: () => void;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const named = model ?? (effort ? undefined : agentLabel(provider));
  const plan = modelChipPlan(availableWidth, named, effort);
  const label = [named && t('Model, {model}', { model: named }), effort && t('Effort, {effort}', { effort })].filter(Boolean).join(', ');
  return (
    <Pressable
      style={({ pressed }) => [styles.chip, pressed && { backgroundColor: colors.active }]}
      onPress={onPress}
      disabled={disabled}
      hitSlop={4}
      accessibilityRole="button"
      accessibilityLabel={label}>
      {named ? (
        <>
          <View style={styles.icon}>
            <AgentIcon provider={provider} size={16} />
          </View>
          {plan.showModel ? (
            <Text style={[styles.text, styles.model]} numberOfLines={1} ellipsizeMode="tail">
              {named}
            </Text>
          ) : null}
        </>
      ) : null}
      {effort && plan.showGauge ? (
        <>
          {named ? <Text style={[styles.text, styles.dot]}>·</Text> : null}
          <View style={styles.icon}>
            <Icon name="IconGauge" size={13} color={colors.inkDim} />
          </View>
          {plan.showEffortWord ? (
            <Text style={[styles.text, named ? styles.effort : styles.effortShrink]} numberOfLines={1} ellipsizeMode="tail">
              {effort}
            </Text>
          ) : null}
        </>
      ) : null}
      {plan.showChevron ? (
        <View style={styles.chevron}>
          <Icon name="IconChevron" size={10} color={named ? colors.accent : colors.inkDim} />
        </View>
      ) : null}
    </Pressable>
  );
}

const makeStyles = (colors: Palette) =>
  StyleSheet.create({
    chip: {
      flexDirection: 'row',
      alignItems: 'center',
      gap: 4,
      height: 34,
      paddingHorizontal: 6,
      borderRadius: 7,
      flexShrink: 1,
      minWidth: 0,
      maxWidth: 260,
      overflow: 'hidden',
    },
    icon: { flexShrink: 0 },
    text: {
      fontFamily: fonts.ui,
      fontSize: 12.5,
      lineHeight: 16,
      color: colors.inkDim,
      ...Platform.select({ android: { includeFontPadding: false, textAlignVertical: 'center' as const } }),
    },
    model: { color: colors.accent, flexShrink: 1, minWidth: 0 },
    dot: { color: colors.inkFaint, flexShrink: 0 },
    effort: { flexShrink: 0 },
    effortShrink: { flexShrink: 1, minWidth: 0 },
    chevron: {
      width: 10,
      height: 10,
      alignItems: 'center',
      justifyContent: 'center',
      flexShrink: 0,
      opacity: 0.6,
      transform: [{ rotate: '90deg' }],
    },
  });
