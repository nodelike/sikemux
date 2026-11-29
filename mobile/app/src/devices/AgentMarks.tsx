import { memo, useEffect, useState } from 'react';
import { Animated, Easing, StyleSheet, Text, View } from 'react-native';

import Svg, { Circle } from 'react-native-svg';

import type { InLine, TurnState } from '@shared/wire.generated';
import { inLine, ringShare, rowLabel, rowMinutes } from '@shared/calls/words';
import { useT } from '@/i18n';

import { Icon } from '@/ui/Icon';
import { useAnimating } from '@/ui/motion';
import { fonts, type Palette, useColors, useStyles } from '@/ui/theme';

const TWINKLE_PERIOD_MS = 1280;
/** Staggered phase offsets (0..1) for the 3x3 working grid, driven by a single native animation loop. */
const TWINKLE_PHASES = [0, 0.35, 0.68, 0.2, 0.52, 0.84, 0.42, 0.76, 0.12];

function phaseCurve(phase: number): { inputRange: number[]; outputRange: number[] } {
  const high = phase;
  const low = (phase + 0.5) % 1;
  const points = [0, high, low, 1].sort((a, b) => a - b);
  const unique: number[] = [];
  for (const p of points) {
    if (!unique.length || p - unique[unique.length - 1] > 1e-4) unique.push(p);
  }
  const valueAt = (t: number) => 0.6 + 0.4 * Math.cos(2 * Math.PI * (t - phase));
  return { inputRange: unique, outputRange: unique.map(valueAt) };
}

const TWINKLE_CURVES = TWINKLE_PHASES.map(phaseCurve);

// One shared native driver clock across all Working spinners keeps dozens of active rows on 1 native loop.
const workingClock = new Animated.Value(0);
const WORKING_OPACITIES = TWINKLE_CURVES.map((curve) => workingClock.interpolate(curve));
let workingRefs = 0;
let workingLoop: Animated.CompositeAnimation | null = null;

function retainWorkingClock() {
  workingRefs += 1;
  if (workingRefs === 1) {
    workingClock.setValue(0);
    workingLoop = Animated.loop(
      Animated.timing(workingClock, { toValue: 1, duration: TWINKLE_PERIOD_MS, easing: Easing.linear, useNativeDriver: true }),
    );
    workingLoop.start();
  }
}

function releaseWorkingClock() {
  workingRefs = Math.max(0, workingRefs - 1);
  if (workingRefs === 0) {
    workingLoop?.stop();
    workingLoop = null;
    workingClock.setValue(0);
  }
}

/** An agent at work: the rail's three-by-three twinkling squares driven by one shared native loop. */
export const Working = memo(function Working() {
  const styles = useStyles(makeStyles);
  const animating = useAnimating();
  const t = useT();

  useEffect(() => {
    if (!animating) return;
    retainWorkingClock();
    return releaseWorkingClock;
  }, [animating]);

  return (
    <View style={styles.loader} accessible accessibilityLabel={t('Working')}>
      {WORKING_OPACITIES.map((opacity, index) => (
        <Animated.View key={index} style={[styles.cell, animating ? { opacity } : styles.cellStill]} />
      ))}
    </View>
  );
});

/** Rings a needs-you dot sends out when it appears, as the Mac rail's and the notch's do, before it goes still. */
const PINGS = 2;

function Ping({ delay }: { delay: number }) {
  const styles = useStyles(makeStyles);
  const animating = useAnimating();
  const [phase] = useState(() => new Animated.Value(1));
  useEffect(() => {
    if (!animating) return;
    phase.setValue(0);
    const run = Animated.timing(phase, {
      toValue: 1,
      duration: 520,
      delay,
      easing: Easing.bezier(0.2, 0.6, 0.3, 1),
      useNativeDriver: true,
    });
    run.start();
    return () => run.stop();
  }, [phase, delay, animating]);
  const scale = phase.interpolate({ inputRange: [0, 1], outputRange: [0.6, 2.4] });
  const opacity = phase.interpolate({ inputRange: [0, 1], outputRange: [0.9, 0] });
  return <Animated.View style={[styles.ring, { transform: [{ scale }], opacity }]} />;
}

/** Something is waiting on the person: the Mac rail's amber dot, sending out two rings as it appears. */
export function NeedsYou() {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  return (
    <View style={styles.dotBox} accessible accessibilityLabel={t('Needs input')}>
      {Array.from({ length: PINGS }, (_, ring) => (
        <Ping key={ring} delay={ring * 380} />
      ))}
      <View style={[styles.dot, { backgroundColor: colors.warn }]} />
    </View>
  );
}

/** The subagents an agent still has running, as the Mac's tabs and rail count them. */
export function SubagentCount({ count }: { count: number }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  return (
    <View
      style={styles.count}
      accessible
      accessibilityLabel={count === 1 ? t('1 subagent running') : t('{count} subagents running', { count })}>
      <Icon name="IconAgent" size={11} color={colors.live} filled />
      <Text style={styles.countText}>{count}</Text>
    </View>
  );
}

/**
 * Where a heavy command the agent started stands in the host's line, as the Mac's rail says it: "2nd in line", or the
 * thing it waits for while another agent holds it.
 */
export function LinePlace({ line }: { line: InLine }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const words = line.by == null ? inLine(line.place, t) : line.what;
  return (
    <View style={styles.count} accessible accessibilityLabel={words}>
      <Icon name="IconHourglass" size={11} color={colors.warn} />
      <Text style={[styles.countText, line.by != null && styles.thing]} numberOfLines={1}>
        {words}
      </Text>
    </View>
  );
}

/** The shells and monitors an agent still has running, counted beside the Mac's terminal glyph. */
export function ShellCount({ count }: { count: number }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  return (
    <View
      style={styles.count}
      accessible
      accessibilityLabel={count === 1 ? t('1 shell or monitor running') : t('{count} shells or monitors running', { count })}>
      <Icon name="IconCommand" size={11} color={colors.warn} />
      <Text style={styles.countText}>{count}</Text>
    </View>
  );
}

/** How soon a snoozed agent wakes, as the Mac rail says it: minutes, hours, then the weekday. */
export function WakeTime({ at, now }: { at: number; now: number }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const left = Math.max(0, at - now);
  const hour = 3_600_000;
  const words =
    left < hour
      ? `${Math.max(1, Math.ceil(left / 60_000))}m`
      : left < 24 * hour
        ? `${Math.max(1, Math.round(left / hour))}h`
        : new Date(at).toLocaleDateString(undefined, { weekday: 'short' });
  return (
    <View style={styles.count} accessible accessibilityLabel={t('Snoozed, wakes in {time}', { time: words })}>
      <Icon name="IconClock" size={11} color={colors.tertiary} />
      <Text style={[styles.countText, { color: colors.tertiary }]}>{words}</Text>
    </View>
  );
}

/**
 * How an agent's turn stands, as the Mac's rail and the notch mark a row, one state per row: its working squares; a
 * ring filling in the neutral ink as a CI or check wait with an estimate runs, with the minutes left; the pink timer for
 * any other wait, with the time left when it waits for a set time; the amber dot with how long a call has waited; the
 * purple dot once done until the person has seen it, red once failed, a hollow ring once stopped. The core says
 * which.
 */
export function TurnMark({ turn, now }: { turn?: TurnState; now: number }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  if (!turn || turn.seen) return null;
  const share = turn.state === 'waiting' ? ringShare(turn.wait, now) : undefined;
  const time = rowMinutes(turn, now, t);
  const tint = turn.state === 'needsYou' ? colors.warn : turn.state === 'waiting' && share == null ? colors.cmd : colors.tertiary;
  return (
    <View style={styles.count} accessible accessibilityLabel={rowLabel(turn, now, t)}>
      {time ? <Text style={[styles.time, { color: tint }]}>{time}</Text> : null}
      <View style={styles.markBox}>
        {turn.state === 'working' ? (
          <Working />
        ) : turn.state === 'waiting' ? (
          share != null ? (
            <WaitRing share={share} />
          ) : (
            <Icon name="IconTimer" size={11} color={colors.cmd} />
          )
        ) : turn.state === 'needsYou' ? (
          <Dot color={colors.warn} size={7} />
        ) : turn.state === 'done' ? (
          <Dot color={colors.accent} size={7} />
        ) : turn.state === 'failed' ? (
          <Dot color={colors.danger} size={7} />
        ) : turn.state === 'stopped' ? (
          <Dot color={colors.secondary} size={7} hollow />
        ) : null}
      </View>
    </View>
  );
}

/** A ring that fills clockwise from the top in the neutral ink as a wait runs, over the border's track. */
export function WaitRing({ share }: { share: number }) {
  const colors = useColors();
  const radius = (11 - 1.6) / 2;
  const around = 2 * Math.PI * radius;
  return (
    <Svg width={11} height={11}>
      <Circle cx={5.5} cy={5.5} r={radius} stroke={colors.border} strokeWidth={1.6} fill="none" />
      <Circle
        cx={5.5}
        cy={5.5}
        r={radius}
        stroke={colors.secondary}
        strokeWidth={1.6}
        strokeLinecap="round"
        fill="none"
        strokeDasharray={`${around * share} ${around}`}
        transform="rotate(-90 5.5 5.5)"
      />
    </Svg>
  );
}

export function Dot({ color, size = 8, hollow }: { color: string; size?: number; hollow?: boolean }) {
  return (
    <View
      style={[
        { width: size, height: size, borderRadius: size },
        hollow ? { borderWidth: 1.5, borderColor: color } : { backgroundColor: color },
      ]}
    />
  );
}

const makeStyles = (colors: Palette) => {
  return StyleSheet.create({
    loader: { width: 13.5, height: 13.5, flexDirection: 'row', flexWrap: 'wrap', gap: 1.5 },
    cell: { width: 3.5, height: 3.5, borderRadius: 0.75, backgroundColor: colors.live },
    cellStill: { opacity: 0.65 },
    dotBox: { width: 16, height: 16, alignItems: 'center', justifyContent: 'center' },
    ring: { position: 'absolute', width: 7, height: 7, borderRadius: 4, borderWidth: 1, borderColor: colors.warn },
    dot: { width: 7, height: 7, borderRadius: 4 },
    count: { flexDirection: 'row', alignItems: 'center', gap: 3 },
    countText: { fontFamily: fonts.uiMedium, fontSize: 12, color: colors.secondary, fontVariant: ['tabular-nums'] },
    thing: { maxWidth: 56 },
    time: { fontFamily: fonts.ui, fontSize: 11, fontVariant: ['tabular-nums'] },
    markBox: { width: 16, height: 16, alignItems: 'center', justifyContent: 'center' },
  });
};
