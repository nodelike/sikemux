import { memo } from 'react';
import { Pressable, ScrollView, StyleSheet, Text, View } from 'react-native';
import type { Device } from '@sikemux/protocol';

import type { Snapshot } from '@/core/protocol';
import { openCalls } from '@/calls/hostCalls';
import { useHostStatus, useLive, useQuietReconnect } from '@/devices/hub';
import { deviceName, type PairedDevice } from '@/devices/paired';
import { useT } from '@/i18n';
import { haptics } from '@/ui/haptics';
import { Icon } from '@/ui/Icon';
import { fonts, type Palette, translucent, useColors, useStyles } from '@/ui/theme';

/** Counts pending asks (open calls + blocked agents without a duplicate call) and working agents for a host snapshot. */
export function hostActivityCounts(snapshot: Snapshot | undefined): { asks: number; working: number } {
  if (!snapshot) return { asks: 0, working: 0 };
  const calls = openCalls(snapshot);
  const callAgents = new Set(calls.map((call) => call.asker.agentId));
  const blocked = snapshot.inbox.agents.filter(
    (agent) =>
      agent.snoozedUntil == null &&
      agent.settledAt == null &&
      (agent.group === 'blocked' || agent.turn?.state === 'needsYou') &&
      !callAgents.has(agent.agentId),
  ).length;
  return { asks: calls.length + blocked, working: snapshot.inbox.working };
}

const HostPill = memo(function HostPill({
  device,
  accountName,
  selected,
  watching,
  onSelect,
  onManage,
}: {
  device: PairedDevice;
  accountName?: string;
  selected: boolean;
  watching: boolean;
  onSelect: (core: string) => void;
  onManage: (device: PairedDevice) => void;
}) {
  const styles = useStyles(makeStyles);
  const t = useT();
  const live = useLive(device.core, watching);
  const status = useHostStatus(device.core, watching);
  const quietReconnect = useQuietReconnect(device.core);
  const showOnline = status.online || (status.stale && quietReconnect);
  const connecting = !showOnline && status.connecting && !status.problem;
  const counts = hostActivityCounts(live.snapshot);
  const label = accountName || deviceName(device, t);

  return (
    <Pressable
      onPress={() => {
        haptics.select();
        onSelect(device.core);
      }}
      onLongPress={() => {
        haptics.tap();
        onManage(device);
      }}
      accessibilityRole="tab"
      accessibilityState={{ selected }}
      accessibilityLabel={label}
      style={({ pressed }) => [styles.pill, selected && styles.pillOn, pressed && styles.pillPressed]}>
      <View style={[styles.dot, showOnline ? styles.dotOn : connecting ? styles.dotConnecting : styles.dotOff]} />
      <Text style={[styles.pillText, selected && styles.pillTextOn]} numberOfLines={1}>
        {label}
      </Text>
      {counts.asks > 0 ? (
        <Text style={[styles.count, styles.countAsk]}>{counts.asks}</Text>
      ) : counts.working > 0 ? (
        <Text style={[styles.count, styles.countWork]}>{counts.working}</Text>
      ) : null}
    </Pressable>
  );
});

/**
 * Horizontal strip of 1-tap host switcher pills rendered directly under the Home header when 2+ hosts are paired:
 * All (unified view) + one pill per host with status dot and live asks/working badge, plus a pinned hosts button.
 */
export function HostSwitcher({
  devices,
  accountHosts,
  selectedCore,
  watching,
  onSelect,
  onOpenHosts,
  onManageHost,
}: {
  devices: PairedDevice[];
  accountHosts: readonly Device[];
  selectedCore: string | null;
  watching: boolean;
  onSelect: (core: string | null) => void;
  onOpenHosts: () => void;
  onManageHost: (device: PairedDevice) => void;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  if (devices.length < 2) return null;

  return (
    <View style={styles.wrap}>
      <ScrollView horizontal showsHorizontalScrollIndicator={false} contentContainerStyle={styles.strip} accessibilityRole="tablist">
        <Pressable
          onPress={() => {
            if (selectedCore !== null) haptics.select();
            onSelect(null);
          }}
          accessibilityRole="tab"
          accessibilityState={{ selected: selectedCore === null }}
          style={({ pressed }) => [styles.pill, selectedCore === null && styles.pillOn, pressed && styles.pillPressed]}>
          <Text style={[styles.pillText, selectedCore === null && styles.pillTextOn]}>{t('All')}</Text>
        </Pressable>
        {devices.map((device) => {
          const onAccount = accountHosts.find((host) => host.key === device.core);
          return (
            <HostPill
              key={device.core}
              device={device}
              accountName={onAccount?.name}
              selected={selectedCore === device.core}
              watching={watching}
              onSelect={onSelect}
              onManage={onManageHost}
            />
          );
        })}
      </ScrollView>
      <Pressable
        onPress={() => {
          haptics.tap();
          onOpenHosts();
        }}
        hitSlop={4}
        accessibilityRole="button"
        accessibilityLabel={t('Manage hosts')}
        style={({ pressed }) => [styles.manage, pressed && styles.pillPressed]}>
        <Icon name="IconMore" size={16} color={colors.tertiary} />
      </Pressable>
    </View>
  );
}

const makeStyles = (colors: Palette) =>
  StyleSheet.create({
    wrap: {
      flexDirection: 'row',
      alignItems: 'center',
      paddingBottom: 8,
    },
    strip: {
      flexDirection: 'row',
      alignItems: 'center',
      gap: 6,
      paddingLeft: 16,
      paddingRight: 8,
    },
    pill: {
      minHeight: 32,
      flexDirection: 'row',
      alignItems: 'center',
      gap: 6,
      paddingHorizontal: 11,
      borderRadius: 9,
      borderWidth: 1,
      borderColor: colors.border,
      backgroundColor: translucent(colors.raised, 0.72),
    },
    pillOn: {
      backgroundColor: colors.active,
      borderColor: colors.borderStrong,
    },
    pillPressed: { opacity: 0.75 },
    pillText: { fontFamily: fonts.uiMedium, fontSize: 13, color: colors.secondary, maxWidth: 140 },
    pillTextOn: { color: colors.ink },
    dot: { width: 7, height: 7, borderRadius: 4 },
    dotOn: { backgroundColor: colors.live },
    dotConnecting: { backgroundColor: colors.warn },
    dotOff: { borderWidth: 1.5, borderColor: colors.rest },
    count: { fontFamily: fonts.uiSemibold, fontSize: 11, fontVariant: ['tabular-nums'] },
    countAsk: { color: colors.warn },
    countWork: { color: colors.live },
    manage: {
      width: 32,
      height: 32,
      marginRight: 16,
      marginLeft: 4,
      borderRadius: 9,
      borderWidth: 1,
      borderColor: colors.border,
      backgroundColor: translucent(colors.raised, 0.72),
      alignItems: 'center',
      justifyContent: 'center',
    },
  });
