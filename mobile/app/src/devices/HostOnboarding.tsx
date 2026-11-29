import { useEffect, useState, type ReactNode } from 'react';
import { Pressable, Share, StyleSheet, Text, View } from 'react-native';
import { router } from 'expo-router';
import { useUser } from '@clerk/expo';
import * as Clipboard from 'expo-clipboard';
import type { Device } from '@sikemux/protocol';

import { providerName } from '@/account/providers';
import { retryHosts } from '@/account/session';
import { ASKING_AFTER_MS, retryJoin, useHostJoin } from '@/devices/hostJoins';
import { channelLabel } from '@/devices/paired';
import { Working } from '@/devices/AgentMarks';
import { useT } from '@/i18n';
import { Button, IconButton } from '@/ui/controls';
import { DeviceIcon } from '@/ui/Icon';
import { fonts, type Palette, radius, typeFor, useColors, useStyles } from '@/ui/theme';

const DOWNLOAD = 'https://sikemux.com/phone?utm_source=android-app&utm_medium=share';

/** Subtle host tag chip drawn on unified cross-host rows when 2+ hosts are paired. */
export function HostTag({ name }: { name: string }) {
  const styles = useStyles(makeStyles);
  return (
    <View style={styles.hostTag}>
      <Text style={styles.hostTagText} numberOfLines={1}>
        {name}
      </Text>
    </View>
  );
}

/** A host signed in to the same account that this phone has not paired with yet: joining it, or why that stopped. */
export function AccountHostCard({ host }: { host: Device }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const join = useHostJoin(host.key);
  const failure = join && 'stopped' in join ? join.stopped : undefined;
  const since = join && 'joining' in join ? join.joining : undefined;
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (since === undefined) return;
    const timer = setTimeout(() => setNow(Date.now()), Math.max(0, since + ASKING_AFTER_MS - Date.now()));
    return () => clearTimeout(timer);
  }, [since]);
  const asking = since !== undefined && now - since >= ASKING_AFTER_MS;
  const channel = channelLabel(host.channel);
  const line = failure?.title ?? (asking ? t('Waiting for {host} to allow this phone', { host: host.name }) : t('Connecting…'));
  return (
    <View style={[styles.card, failure && styles.away]}>
      <View style={styles.head}>
        <View style={styles.glyph}>
          <DeviceIcon kind="laptop" color={failure ? colors.tertiary : colors.ink} />
          <View style={[styles.presence, failure ? styles.presenceOff : styles.presenceOn]} />
        </View>
        <View style={{ flex: 1 }}>
          <Text style={[styles.name, failure && { color: colors.tertiary }]} numberOfLines={1}>
            {host.name}
          </Text>
          <Text style={styles.meta} numberOfLines={1}>
            {channel ? `${channel} · ${line}` : line}
          </Text>
        </View>
        {failure ? <Button title={t('Try again')} onPress={() => retryJoin(host)} /> : <Working />}
      </View>
      {failure ? (
        <Text style={styles.why} numberOfLines={2}>
          {failure.detail}
        </Text>
      ) : null}
    </View>
  );
}

/** Where the next host lands: it turns into a paired host once it signs in to the account. */
export function HostSlot({ onDismiss }: { onDismiss?: () => void }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  return (
    <View style={styles.slot}>
      <View style={styles.slotTile}>
        <DeviceIcon kind="laptop" size={22} color={colors.tertiary} />
      </View>
      <View style={{ flex: 1 }}>
        <Text style={styles.slotTitle}>{t('Your host goes here')}</Text>
        <View style={styles.watching}>
          <Working />
          <Text style={styles.watchingText}>{t('Watching the account')}</Text>
        </View>
      </View>
      {onDismiss ? <IconButton name="IconClose" label={t('Stop adding a host')} onPress={onDismiss} /> : null}
    </View>
  );
}

/** Where the list stands while the account's hosts are still being read, or could not be. */
export function AccountNote({ problem }: { problem?: string }) {
  const styles = useStyles(makeStyles);
  const t = useT();
  return (
    <View style={styles.note} accessibilityLiveRegion="polite">
      {problem ? null : <Working />}
      <Text style={styles.noteText}>
        {problem ? t("Couldn't list the hosts on your account.") : t('Looking for hosts on your account')}
      </Text>
      {problem ? <Button title={t('Try again')} onPress={retryHosts} /> : null}
    </View>
  );
}

function Step({ number, children }: { number: number; children: ReactNode }) {
  const styles = useStyles(makeStyles);
  return (
    <View style={styles.step}>
      <View style={styles.stepNumber}>
        <Text style={styles.stepNumberText} maxFontSizeMultiplier={1.3}>
          {number}
        </Text>
      </View>
      <Text style={styles.stepText}>{children}</Text>
    </View>
  );
}

function Strong({ sentence, value }: { sentence: string; value: string }) {
  const styles = useStyles(makeStyles);
  const [before, after = ''] = sentence.split(/\{\w+\}/);
  return (
    <>
      {before}
      <Text style={styles.strong}>{value}</Text>
      {after}
    </>
  );
}

function OnboardingChip({ title, primary, onPress }: { title: string; primary?: boolean; onPress: () => void }) {
  const styles = useStyles(makeStyles);
  return (
    <Pressable
      onPress={onPress}
      hitSlop={4}
      accessibilityRole="button"
      style={({ pressed }) => [styles.chip, primary && styles.chipPrimary, pressed && { opacity: 0.85 }]}>
      <Text style={[styles.chipText, primary && styles.chipTextPrimary]}>{title}</Text>
    </Pressable>
  );
}

/** How to bring a host in: install Sikemux there and sign in to this account; the phone then connects by itself. */
export function BringItIn({ onCode }: { onCode?: () => void }) {
  const styles = useStyles(makeStyles);
  const t = useT();
  const { user } = useUser();
  const [copied, setCopied] = useState(false);
  const account = [providerName(user?.externalAccounts[0]?.provider), user?.primaryEmailAddress?.emailAddress].filter(Boolean).join(' · ');

  useEffect(() => {
    if (!copied) return;
    const reset = setTimeout(() => setCopied(false), 2000);
    return () => clearTimeout(reset);
  }, [copied]);

  const send = () => {
    Share.share({ message: DOWNLOAD }).catch(() => {});
  };
  const copy = () => {
    Clipboard.setStringAsync(DOWNLOAD)
      .then(() => setCopied(true))
      .catch((error: unknown) => console.warn('sikemux: could not copy the download link', error));
  };

  return (
    <View style={styles.how}>
      <Text style={styles.howTitle}>{t('Bring it in')}</Text>
      <View style={styles.steps}>
        <Step number={1}>
          <Strong sentence={t('Get Sikemux from {site}')} value="sikemux.com" />
        </Step>
        <Step number={2}>
          <Strong sentence={t('Sign in with {account}')} value={account || t('this account')} />
        </Step>
        <Step number={3}>{t('It shows up here and connects by itself')}</Step>
      </View>
      <View style={styles.chips}>
        <OnboardingChip primary title={t('Send me the link')} onPress={send} />
        <OnboardingChip title={copied ? t('Copied') : t('Copy link')} onPress={copy} />
        <OnboardingChip
          title={t('Have a code?')}
          onPress={() => {
            onCode?.();
            router.push('/host-sign-in');
          }}
        />
      </View>
    </View>
  );
}

const makeStyles = (colors: Palette) => {
  const type = typeFor(colors);
  return StyleSheet.create({
    hostTag: {
      maxWidth: 88,
      paddingHorizontal: 5,
      paddingVertical: 1.5,
      borderRadius: 4,
      borderWidth: 1,
      borderColor: colors.border,
      backgroundColor: colors.overlay,
    },
    hostTagText: { fontFamily: fonts.uiMedium, fontSize: 10, color: colors.secondary },
    card: { borderRadius: 16, borderWidth: 1, borderColor: colors.border, backgroundColor: colors.raised, overflow: 'hidden' },
    away: { backgroundColor: 'transparent' },
    head: { flexDirection: 'row', alignItems: 'center', gap: 14, paddingVertical: 14, paddingLeft: 16, paddingRight: 14 },
    glyph: { width: 34, height: 34, alignItems: 'center', justifyContent: 'center' },
    presence: { position: 'absolute', right: -1, bottom: 3, width: 10, height: 10, borderRadius: 5, borderWidth: 2.5 },
    presenceOn: { backgroundColor: colors.live, borderColor: colors.raised },
    presenceOff: { backgroundColor: colors.ground, borderColor: colors.rest },
    name: { ...type.heading },
    meta: { ...type.meta, marginTop: 2 },
    why: { ...type.meta, marginTop: -6, paddingLeft: 64, paddingRight: 14, paddingBottom: 14 },
    slot: {
      flexDirection: 'row',
      alignItems: 'center',
      gap: 12,
      padding: 14,
      borderRadius: radius.row,
      borderWidth: 1.5,
      borderStyle: 'dashed',
      borderColor: colors.borderStrong,
    },
    slotTile: {
      width: 40,
      height: 40,
      borderRadius: radius.control,
      alignItems: 'center',
      justifyContent: 'center',
      backgroundColor: colors.active,
    },
    note: { flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 10, paddingVertical: 24, paddingHorizontal: 8 },
    noteText: { ...type.meta, flexShrink: 1, textAlign: 'center' },
    slotTitle: { ...type.row, color: colors.secondary },
    watching: { flexDirection: 'row', alignItems: 'center', gap: 7, marginTop: 3 },
    watchingText: { ...type.meta, fontSize: 12.5 },
    how: {
      marginTop: 8,
      padding: 16,
      borderRadius: radius.card,
      borderWidth: 1,
      borderColor: colors.border,
      backgroundColor: colors.raised,
    },
    howTitle: { fontFamily: fonts.uiSemibold, fontSize: 15, color: colors.ink },
    steps: { marginTop: 10, gap: 9 },
    step: { flexDirection: 'row', alignItems: 'flex-start', gap: 10 },
    stepNumber: {
      minWidth: 20,
      minHeight: 20,
      borderRadius: 10,
      alignItems: 'center',
      justifyContent: 'center',
      backgroundColor: colors.active,
    },
    stepNumberText: { fontFamily: fonts.uiSemibold, fontSize: 11.5, color: colors.ink },
    stepText: { flex: 1, fontFamily: fonts.ui, fontSize: 14, lineHeight: 20, color: colors.secondary },
    strong: { fontFamily: fonts.uiSemibold, color: colors.ink },
    chips: { flexDirection: 'row', flexWrap: 'wrap', gap: 8, marginTop: 14 },
    chip: {
      minHeight: 36,
      paddingHorizontal: 14,
      justifyContent: 'center',
      borderRadius: radius.control,
      borderWidth: 1,
      borderColor: colors.borderStrong,
    },
    chipPrimary: { backgroundColor: colors.ink, borderColor: colors.ink },
    chipText: { fontFamily: fonts.uiSemibold, fontSize: 14, color: colors.ink },
    chipTextPrimary: { color: colors.ground },
  });
};
