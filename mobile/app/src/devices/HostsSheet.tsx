import { useState } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { router } from 'expo-router';
import type { Device } from '@sikemux/protocol';

import { useAccountHosts } from '@/account/session';
import { useForget } from '@/devices/ForgetSheet';
import { AccountHostCard, BringItIn, HostSlot } from '@/devices/HostOnboarding';
import { hostActivityCounts } from '@/devices/HostSwitcher';
import { useHostStatus, useLive, useQuietReconnect } from '@/devices/hub';
import { channelLabel, deviceKind, deviceName, type PairedDevice } from '@/devices/paired';
import { summary } from '@/devices/status';
import { useT } from '@/i18n';
import { haptics } from '@/ui/haptics';
import { Button, IconButton } from '@/ui/controls';
import { DeviceIcon, Icon } from '@/ui/Icon';
import { PromptGlyph } from '@/ui/prompt';
import { Sheet } from '@/ui/Sheet';
import { fonts, type Palette, radius, typeFor, useColors, useStyles } from '@/ui/theme';

type SheetMode = 'list' | 'pair' | { host: PairedDevice };

function formatVersion(device: PairedDevice): string | null {
  const parts = [channelLabel(device.channel), device.version ? `v${device.version}` : null].filter(Boolean);
  return parts.length ? parts.join(' · ') : null;
}

function HostSheetRow({
  device,
  accountName,
  offAccount,
  selected,
  divided,
  onSelect,
  onManage,
}: {
  device: PairedDevice;
  accountName?: string;
  offAccount: boolean;
  selected: boolean;
  divided: boolean;
  onSelect: () => void;
  onManage: () => void;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const live = useLive(device.core);
  const status = useHostStatus(device.core);
  const quietReconnect = useQuietReconnect(device.core);
  const showOnline = status.online || (status.stale && quietReconnect);
  const connecting = !showOnline && status.connecting && !status.problem;
  const counts = hostActivityCounts(live.snapshot);
  const version = formatVersion(device);
  const state = offAccount
    ? t('Not on your account')
    : showOnline && live.snapshot
      ? summary(live.snapshot, t)
      : showOnline
        ? t('Online')
        : status.line;
  const accessNote = device.access === 'watch' ? t('Watch only') : null;
  const meta = [version, accessNote, state].filter(Boolean).join(' · ');

  return (
    <View style={[styles.hostRow, selected && styles.hostRowSelected, divided && styles.hostRowDivided]}>
      <Pressable
        onPress={onSelect}
        style={({ pressed }) => [styles.hostRowMain, pressed && { opacity: 0.75 }]}
        accessibilityRole="button"
        accessibilityState={{ selected }}>
        <View style={styles.glyph}>
          <DeviceIcon kind={deviceKind(device.model)} size={22} color={showOnline || connecting ? colors.ink : colors.tertiary} />
          <View style={[styles.presence, showOnline ? styles.presenceOn : connecting ? styles.presenceConn : styles.presenceOff]} />
        </View>
        <View style={styles.hostInfo}>
          <View style={styles.hostNameLine}>
            <Text style={[styles.hostName, !showOnline && !connecting && { color: colors.tertiary }]} numberOfLines={1}>
              {accountName || deviceName(device, t)}
            </Text>
            {selected ? <Icon name="IconCheck" size={14} color={colors.accent} /> : null}
          </View>
          <Text style={styles.hostMeta} numberOfLines={1}>
            {meta}
            {counts.working > 0 ? (
              <Text style={{ color: colors.live }}>{` · ${t('{count} working', { count: counts.working })}`}</Text>
            ) : null}
            {counts.asks > 0 ? (
              <Text style={{ color: colors.warn }}>{` · ${counts.asks} ${counts.asks === 1 ? t('ask') : t('asks')}`}</Text>
            ) : null}
          </Text>
        </View>
      </Pressable>
      <IconButton name="IconMore" label={t('Host options')} onPress={onManage} />
    </View>
  );
}

function HostManageBody({
  device,
  accountName,
  showBack,
  onBack,
  onClose,
}: {
  device: PairedDevice;
  accountName?: string;
  showBack: boolean;
  onBack: () => void;
  onClose: () => void;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const status = useHostStatus(device.core);
  const { forgetting, problem, leave } = useForget(device, onClose);
  const name = accountName || deviceName(device, t);
  const version = formatVersion(device);
  const detail = [version, device.access === 'watch' ? t('Watch only') : null, status.line].filter(Boolean).join(' · ');

  return (
    <View style={styles.manageBody}>
      <View style={styles.subHead}>
        {showBack ? (
          <Pressable onPress={onBack} hitSlop={8} style={styles.backButton} accessibilityRole="button" accessibilityLabel={t('Back')}>
            <View style={{ transform: [{ rotate: '180deg' }] }}>
              <Icon name="IconChevron" size={18} color={colors.secondary} />
            </View>
          </Pressable>
        ) : (
          <View style={styles.backSpacer} />
        )}
        <Text style={styles.subTitle} numberOfLines={1}>
          {name}
        </Text>
        <View style={styles.backSpacer} />
      </View>
      <View style={styles.manageGlyph}>
        <PromptGlyph icon={deviceKind(device.model)} small />
        <Text style={styles.manageDetail} numberOfLines={2}>
          {detail}
        </Text>
      </View>
      {device.access === 'full' ? (
        <Button
          title={t('Paired devices')}
          onPress={() => {
            onClose();
            router.push(`/device/${device.core}/pairing`);
          }}
        />
      ) : null}
      {problem ? <Text style={styles.problem}>{problem}</Text> : null}
      <Button
        kind="danger"
        icon="IconTrash"
        title={forgetting ? t('Forgetting…') : t('Forget this host')}
        onPress={leave}
        disabled={forgetting}
        style={styles.forgetButton}
      />
    </View>
  );
}

/**
 * Bottom sheet for viewing all paired hosts (versions, connection state, activity), switching or managing/forgetting a
 * host, and pairing a new host.
 */
export function HostsSheet({
  visible,
  devices,
  selectedCore,
  initialHost,
  onSelect,
  onClose,
}: {
  visible: boolean;
  devices: PairedDevice[];
  selectedCore: string | null;
  initialHost?: PairedDevice | null;
  onSelect: (core: string | null) => void;
  onClose: () => void;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const { hosts, loaded, problem } = useAccountHosts();
  const listed = loaded && !problem;
  const unpaired = hosts.filter((host) => !devices.some((device) => device.core === host.key));
  const [mode, setMode] = useState<SheetMode>('list');
  const [lastOpen, setLastOpen] = useState<{ visible: boolean; initial?: string }>({ visible: false });
  const initialKey = initialHost?.core;
  if (visible !== lastOpen.visible || (visible && initialKey !== lastOpen.initial)) {
    setLastOpen({ visible, initial: initialKey });
    if (visible) setMode(initialHost ? { host: initialHost } : 'list');
  }

  const managing = typeof mode === 'object' ? devices.find((known) => known.core === mode.host.core) : undefined;

  return (
    <Sheet visible={visible} onClose={onClose}>
      {managing ? (
        <HostManageBody
          device={managing}
          accountName={hosts.find((host) => host.key === managing.core)?.name}
          showBack
          onBack={() => setMode('list')}
          onClose={onClose}
        />
      ) : mode === 'pair' ? (
        <View style={styles.pairBody}>
          <View style={styles.subHead}>
            <Pressable
              onPress={() => setMode('list')}
              hitSlop={8}
              style={styles.backButton}
              accessibilityRole="button"
              accessibilityLabel={t('Back')}>
              <View style={{ transform: [{ rotate: '180deg' }] }}>
                <Icon name="IconChevron" size={18} color={colors.secondary} />
              </View>
            </Pressable>
            <Text style={styles.subTitle}>{t('Pair a host')}</Text>
            <View style={styles.backSpacer} />
          </View>
          <HostSlot />
          <BringItIn onCode={onClose} />
        </View>
      ) : (
        <View style={styles.listBody}>
          <View style={styles.sheetHead}>
            <Text style={styles.sheetTitle}>{t('Hosts')}</Text>
            <Text style={styles.sheetCount}>{devices.length}</Text>
          </View>
          {devices.length ? (
            <View style={styles.group}>
              {devices.map((device, index) => {
                const onAccount = hosts.find((host) => host.key === device.core);
                const selected = devices.length > 1 && selectedCore === device.core;
                return (
                  <HostSheetRow
                    key={device.core}
                    device={device}
                    accountName={onAccount?.name}
                    offAccount={listed && !onAccount}
                    selected={selected}
                    divided={index > 0}
                    onSelect={() => {
                      haptics.select();
                      if (devices.length > 1) {
                        onSelect(device.core);
                        onClose();
                      } else {
                        setMode({ host: device });
                      }
                    }}
                    onManage={() => {
                      haptics.tap();
                      setMode({ host: device });
                    }}
                  />
                );
              })}
            </View>
          ) : null}
          {unpaired.map((host) => (
            <AccountHostCard key={host.key} host={host} />
          ))}
          <Pressable
            onPress={() => {
              haptics.tap();
              setMode('pair');
            }}
            accessibilityRole="button"
            style={({ pressed }) => [styles.pairRow, pressed && { opacity: 0.7 }]}>
            <Icon name="IconPlus" size={17} color={colors.accent} />
            <Text style={styles.pairRowText}>{t('Pair a host')}</Text>
          </Pressable>
        </View>
      )}
    </Sheet>
  );
}

/** Compact host picker opened when starting a new chat from All-hosts mode with 2+ full-access hosts. */
export function NewChatHostSheet({
  visible,
  devices,
  accountHosts,
  onPick,
  onClose,
}: {
  visible: boolean;
  devices: PairedDevice[];
  accountHosts: readonly Device[];
  onPick: (core: string) => void;
  onClose: () => void;
}) {
  const styles = useStyles(makeStyles);
  const t = useT();
  return (
    <Sheet visible={visible} onClose={onClose}>
      <View style={styles.listBody}>
        <Text style={styles.sheetTitle}>{t('New chat on')}</Text>
        <View style={styles.group}>
          {devices.map((device, index) => (
            <NewChatHostRow
              key={device.core}
              device={device}
              accountName={accountHosts.find((host) => host.key === device.core)?.name}
              divided={index > 0}
              onPick={() => {
                haptics.tap();
                onClose();
                onPick(device.core);
              }}
            />
          ))}
        </View>
      </View>
    </Sheet>
  );
}

function NewChatHostRow({
  device,
  accountName,
  divided,
  onPick,
}: {
  device: PairedDevice;
  accountName?: string;
  divided: boolean;
  onPick: () => void;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const status = useHostStatus(device.core);
  const quietReconnect = useQuietReconnect(device.core);
  const showOnline = status.online || (status.stale && quietReconnect);
  return (
    <Pressable
      onPress={onPick}
      disabled={!showOnline}
      accessibilityRole="button"
      style={({ pressed }) => [
        styles.pickRow,
        divided && styles.hostRowDivided,
        !showOnline && { opacity: 0.45 },
        pressed && { opacity: 0.75 },
      ]}>
      <View style={[styles.pickDot, showOnline ? styles.presenceOn : styles.presenceOff]} />
      <View style={styles.hostInfo}>
        <Text style={styles.hostName} numberOfLines={1}>
          {accountName || deviceName(device, t)}
        </Text>
        <Text style={styles.hostMeta} numberOfLines={1}>
          {showOnline ? status.facts || t('Online') : status.line}
        </Text>
      </View>
      <Icon name="IconChevron" size={14} color={colors.tertiary} />
    </Pressable>
  );
}

const makeStyles = (colors: Palette) => {
  const type = typeFor(colors);
  return StyleSheet.create({
    listBody: { gap: 10, paddingHorizontal: 2 },
    sheetHead: { flexDirection: 'row', alignItems: 'baseline', justifyContent: 'space-between', paddingHorizontal: 4 },
    sheetTitle: { fontFamily: fonts.uiSemibold, fontSize: 17, letterSpacing: -0.35, color: colors.ink },
    sheetCount: { ...type.meta, fontVariant: ['tabular-nums'] },
    group: {
      borderRadius: radius.card,
      borderWidth: 1,
      borderColor: colors.border,
      backgroundColor: colors.raised,
      overflow: 'hidden',
    },
    hostRow: { flexDirection: 'row', alignItems: 'center', paddingLeft: 12, paddingRight: 4, minHeight: 58 },
    hostRowSelected: { backgroundColor: colors.active },
    hostRowDivided: { borderTopWidth: 1, borderTopColor: colors.border },
    hostRowMain: { flex: 1, flexDirection: 'row', alignItems: 'center', gap: 12, paddingVertical: 10 },
    glyph: { width: 28, height: 28, alignItems: 'center', justifyContent: 'center' },
    presence: { position: 'absolute', right: -2, bottom: 0, width: 9, height: 9, borderRadius: 5, borderWidth: 2 },
    presenceOn: { backgroundColor: colors.live, borderColor: colors.raised },
    presenceConn: { backgroundColor: colors.warn, borderColor: colors.raised },
    presenceOff: { backgroundColor: colors.ground, borderColor: colors.rest },
    hostInfo: { flex: 1, minWidth: 0 },
    hostNameLine: { flexDirection: 'row', alignItems: 'center', gap: 6 },
    hostName: { fontFamily: fonts.uiSemibold, fontSize: 15, letterSpacing: -0.2, color: colors.ink, flexShrink: 1 },
    hostMeta: { ...type.meta, fontSize: 12, marginTop: 2 },
    pairRow: {
      flexDirection: 'row',
      alignItems: 'center',
      gap: 10,
      minHeight: 46,
      paddingHorizontal: 10,
      borderRadius: radius.control,
    },
    pairRowText: { fontFamily: fonts.uiSemibold, fontSize: 15, color: colors.accent },
    pairBody: { gap: 10, paddingHorizontal: 2 },
    manageBody: { gap: 12, paddingHorizontal: 4 },
    subHead: { flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between' },
    backButton: { width: 36, height: 36, alignItems: 'center', justifyContent: 'center', marginLeft: -8 },
    backSpacer: { width: 36 },
    subTitle: { flex: 1, textAlign: 'center', fontFamily: fonts.uiSemibold, fontSize: 16, color: colors.ink },
    manageGlyph: { alignItems: 'center', gap: 10, paddingVertical: 6 },
    manageDetail: { ...type.meta, textAlign: 'center' },
    problem: { fontFamily: fonts.ui, fontSize: 13.5, lineHeight: 19, color: colors.danger },
    forgetButton: { marginTop: 4 },
    pickRow: { flexDirection: 'row', alignItems: 'center', gap: 12, paddingHorizontal: 14, paddingVertical: 12, minHeight: 54 },
    pickDot: { width: 8, height: 8, borderRadius: 4, borderWidth: 1.5, borderColor: 'transparent' },
  });
};
