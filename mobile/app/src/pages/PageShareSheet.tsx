import { useEffect, useState } from 'react';
import { Pressable, Share, StyleSheet, Text, View } from 'react-native';
import * as Clipboard from 'expo-clipboard';
import type { ConnectionLike } from '@sikemux/native';

import { formatTimeLeft } from '@shared/lib/format';
import { problem as problemOf } from '@/core/problem';
import { Working } from '@/devices/AgentMarks';
import { useT } from '@/i18n';
import { Button, Track } from '@/ui/controls';
import { haptics } from '@/ui/haptics';
import { Icon } from '@/ui/Icon';
import { useMinute } from '@/ui/motion';
import { Sheet } from '@/ui/Sheet';
import { fonts, type Palette, useColors, useStyles } from '@/ui/theme';
import { notifyPagesChanged, optimisticStopPageShare, sharePage, type PageShare } from './api';

const HOUR_MS = 60 * 60 * 1000;
const DAY_MS = 24 * HOUR_MS;

type Expiry = '24h' | '7d' | '30d';
type Visibility = 'accounts' | 'anyone';

const EXPIRY_MS: Record<Expiry, number> = {
  '24h': DAY_MS,
  '7d': 7 * DAY_MS,
  '30d': 30 * DAY_MS,
};

const COPIED_MS = 1500;

export function PageShareSheet({
  core,
  connection,
  pageId,
  title,
  share,
  canAct,
  visible,
  onClose,
  onShareChange,
  onError,
}: {
  core: string;
  connection: ConnectionLike | undefined;
  pageId: string;
  title: string;
  share?: PageShare;
  canAct: boolean;
  visible: boolean;
  onClose: () => void;
  onShareChange: (share: PageShare | undefined) => void;
  onError?: (message: string) => void;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const minute = useMinute();

  const [anyone, setAnyone] = useState(share?.anyone ?? true);
  const [expiry, setExpiry] = useState<Expiry>('7d');
  const [activity, setActivity] = useState<'creating' | 'updating' | 'stopping'>();
  const [error, setError] = useState<string>();
  const [copied, setCopied] = useState(false);
  const [wasVisible, setWasVisible] = useState(visible);
  const [syncedAnyone, setSyncedAnyone] = useState(share?.anyone);

  if (visible !== wasVisible || (visible && share?.anyone !== syncedAnyone)) {
    setWasVisible(visible);
    setSyncedAnyone(share?.anyone);
    if (visible) {
      setAnyone(share?.anyone ?? true);
      if (visible !== wasVisible) {
        setError(undefined);
        setCopied(false);
      }
    }
  }

  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), COPIED_MS);
    return () => clearTimeout(timer);
  }, [copied]);

  const busy = activity !== undefined;
  const now = minute * 60_000;
  const shownError = !busy ? (error ?? share?.problem) : undefined;

  const copyUrl = async (url: string) => {
    await Clipboard.setStringAsync(url);
    haptics.select();
    setCopied(true);
  };

  const runShare = async (nextAnyone: boolean, previousAnyone?: boolean) => {
    if (!connection || !canAct || busy) return;
    const fresh = !share;
    setActivity(fresh ? 'creating' : 'updating');
    setError(undefined);
    try {
      const next = await sharePage(connection, {
        id: pageId,
        lifetimeMs: EXPIRY_MS[expiry],
        anyone: nextAnyone,
        told: true,
      });
      onShareChange(next);
      notifyPagesChanged(core);
      if (fresh) await copyUrl(next.url);
      else haptics.success();
    } catch (err) {
      if (previousAnyone !== undefined) setAnyone(previousAnyone);
      haptics.failure();
      setError(problemOf(err));
    } finally {
      setActivity(undefined);
    }
  };

  const changeVisibility = (value: Visibility) => {
    const nextAnyone = value === 'anyone';
    if (nextAnyone === anyone || busy) return;
    haptics.select();
    const previous = anyone;
    setAnyone(nextAnyone);
    if (share) void runShare(nextAnyone, previous);
  };

  const stop = async () => {
    if (!connection || !canAct || busy) return;
    const previousShare = share;
    setError(undefined);
    haptics.success();
    onShareChange(undefined);
    onClose();
    try {
      await optimisticStopPageShare(core, connection, pageId);
    } catch (err) {
      onShareChange(previousShare);
      haptics.failure();
      const message = problemOf(err);
      setError(message);
      onError?.(message);
    }
  };

  const systemShare = async () => {
    if (!share) return;
    haptics.tap();
    try {
      await Share.share({ message: share.url, url: share.url, title });
    } catch {
      // Dismissed or cancelled by system sheet.
    }
  };

  const visibilityValue: Visibility = anyone ? 'anyone' : 'accounts';

  return (
    <Sheet visible={visible} onClose={onClose}>
      <View style={styles.body}>
        <View style={styles.head}>
          <View style={styles.headLeft}>
            <Icon name="IconShare" size={18} color={colors.accent} />
            <Text style={styles.title} numberOfLines={1} accessibilityRole="header">
              {share ? t('Shared') : t('Share this artifact')}
            </Text>
          </View>
          <Pressable onPress={onClose} hitSlop={8} style={styles.close} accessibilityRole="button" accessibilityLabel={t('Close')}>
            <Icon name="IconClose" size={16} color={colors.tertiary} />
          </Pressable>
        </View>

        <View style={styles.notes}>
          <Text style={styles.prose}>
            {anyone
              ? t('Anyone who has the link can view this artifact, without signing in.')
              : t('Anyone signed in to Sikemux who has the link can view this artifact.')}
          </Text>
          <Text style={styles.prose}>
            {t(
              'The artifact stays sealed with the key in the link, so our server cannot read it. Its title and your name are shown in the link preview.',
            )}
          </Text>
        </View>

        <View style={styles.section}>
          <View style={styles.labelRow}>
            <Text style={styles.label}>{t('Who can view')}</Text>
            {activity === 'updating' ? (
              <View style={styles.saving}>
                <Working />
                <Text style={styles.savingText}>{t('Saving…')}</Text>
              </View>
            ) : null}
          </View>
          <View pointerEvents={busy || !canAct ? 'none' : 'auto'} style={(busy || !canAct) && styles.dim}>
            <Track
              options={[
                { value: 'accounts', label: t('Sikemux accounts') },
                { value: 'anyone', label: t('Anyone with link') },
              ]}
              value={visibilityValue}
              onChange={changeVisibility}
            />
          </View>
        </View>

        {share ? (
          <View style={styles.section}>
            <Text style={styles.label}>{t('Link')}</Text>
            <View style={styles.urlBox}>
              <Text style={styles.urlText} numberOfLines={1} ellipsizeMode="middle" selectable>
                {share.url}
              </Text>
            </View>
            <Text style={styles.meta}>{t('Ends in {left}', { left: formatTimeLeft(share.expiresAt, now, t) })}</Text>
            <View style={styles.actionsRow}>
              <Button
                kind="primary"
                icon={copied ? 'IconCheck' : 'IconCopy'}
                title={copied ? t('Copied') : t('Copy link')}
                onPress={() => void copyUrl(share.url)}
                disabled={busy}
                style={styles.halfButton}
              />
              <Button
                kind="neutral"
                icon="IconShare"
                title={t('Share')}
                onPress={() => void systemShare()}
                disabled={busy}
                style={styles.halfButton}
              />
            </View>
          </View>
        ) : (
          <View style={styles.section}>
            <Text style={styles.label}>{t('Link works for')}</Text>
            <View pointerEvents={busy || !canAct ? 'none' : 'auto'} style={(busy || !canAct) && styles.dim}>
              <Track
                options={[
                  { value: '24h', label: t('24h') },
                  { value: '7d', label: t('7d') },
                  { value: '30d', label: t('30d') },
                ]}
                value={expiry}
                onChange={(next) => {
                  haptics.select();
                  setExpiry(next);
                }}
              />
            </View>
          </View>
        )}

        {shownError ? <Text style={styles.error}>{shownError}</Text> : null}
        {!canAct ? <Text style={styles.meta}>{t('Connect with full access to change sharing.')}</Text> : null}

        <View style={styles.footer}>
          {share ? (
            <Button
              kind="danger"
              icon="IconStop"
              title={activity === 'stopping' ? t('Stopping…') : t('Stop sharing')}
              busy={activity === 'stopping'}
              disabled={!canAct || busy}
              onPress={() => void stop()}
            />
          ) : (
            <Button
              kind="primary"
              icon="IconLink"
              title={activity === 'creating' ? t('Creating link…') : t('Create link')}
              busy={activity === 'creating'}
              disabled={!canAct || busy}
              onPress={() => void runShare(anyone)}
            />
          )}
        </View>
      </View>
    </Sheet>
  );
}

const makeStyles = (colors: Palette) =>
  StyleSheet.create({
    body: { paddingHorizontal: 4, gap: 16, paddingBottom: 4 },
    head: { flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingTop: 2 },
    headLeft: { flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 10 },
    title: { flexShrink: 1, fontFamily: fonts.uiSemibold, fontSize: 17, letterSpacing: -0.35, color: colors.ink },
    close: { width: 36, height: 36, alignItems: 'center', justifyContent: 'center' },
    notes: { gap: 8 },
    prose: { fontFamily: fonts.ui, fontSize: 13.5, lineHeight: 19, color: colors.secondary },
    section: { gap: 8 },
    labelRow: { flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between' },
    label: { fontFamily: fonts.uiMedium, fontSize: 12.5, color: colors.tertiary },
    saving: { flexDirection: 'row', alignItems: 'center', gap: 6 },
    savingText: { fontFamily: fonts.ui, fontSize: 12, color: colors.tertiary },
    dim: { opacity: 0.55 },
    urlBox: {
      minHeight: 42,
      paddingHorizontal: 12,
      justifyContent: 'center',
      borderRadius: 10,
      borderWidth: 1,
      borderColor: colors.border,
      backgroundColor: colors.sunken,
    },
    urlText: { fontFamily: fonts.mono, fontSize: 12.5, color: colors.ink },
    meta: { fontFamily: fonts.ui, fontSize: 12.5, color: colors.tertiary },
    actionsRow: { flexDirection: 'row', gap: 8, marginTop: 2 },
    halfButton: { flex: 1, minHeight: 44 },
    error: { fontFamily: fonts.ui, fontSize: 13, lineHeight: 18, color: colors.danger },
    footer: { paddingTop: 2 },
  });
