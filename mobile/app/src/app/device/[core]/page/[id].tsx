import { useCallback, useEffect, useState } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { useLocalSearchParams } from 'expo-router';

import { problem as problemOf } from '@/core/problem';
import { Working } from '@/devices/AgentMarks';
import { connectionOf, retry, shallowEqual, useDevices, useHostSlice, type Live } from '@/devices/hub';
import { useT } from '@/i18n';
import { ArtifactWebView } from '@/pages/ArtifactWebView';
import { PageShareSheet } from '@/pages/PageShareSheet';
import {
  cachedPage,
  optimisticKeepPage,
  recordPageShare,
  recordPageUpdate,
  useArtifactHtml,
  type ListedPage,
  type PageShare,
} from '@/pages/api';
import { keepLabel } from '@/pages/life';
import { Button } from '@/ui/controls';
import { haptics } from '@/ui/haptics';
import { Icon } from '@/ui/Icon';
import { useMinute } from '@/ui/motion';
import { Prompt } from '@/ui/prompt';
import { Nav, Screen, useBottomGap } from '@/ui/screen';
import { fonts, type Palette, useColors, useStyles, useType } from '@/ui/theme';

const TOAST_MS = 2400;
const WEB_REVEAL_FALLBACK_MS = 2500;

const selectArtifactHost = (live: Live) => ({
  status: live.status,
  connection: connectionOf(live),
  problem: live.status === 'closed' ? live.problem : undefined,
});

export { Crashed as ErrorBoundary } from '@/ui/Crashed';

export default function ArtifactScreen() {
  const { core, id, title: initialTitle } = useLocalSearchParams<{ core: string; id: string; title?: string }>();
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const type = useType();
  const t = useT();
  const host = useHostSlice(core, selectArtifactHost, shallowEqual);
  const connection = host.connection;
  const { devices } = useDevices();
  const watchOnly = devices.find((paired) => paired.core === core)?.access === 'watch';
  const canAct = !watchOnly && host.status === 'open';
  const minute = useMinute();
  const bottom = useBottomGap();

  const [initialMeta] = useState<ListedPage | undefined>(() => cachedPage(core, id));
  const [overrideMeta, setOverrideMeta] = useState<ListedPage | undefined>();
  const [fallbackShare, setFallbackShare] = useState<PageShare>();
  const [paintedOnce, setPaintedOnce] = useState(false);
  const [reloadTick, setReloadTick] = useState(0);
  const [sharingOpen, setSharingOpen] = useState(false);
  const [toast, setToast] = useState<string>();

  const showToast = useCallback((message: string) => {
    setToast(message);
  }, []);

  useEffect(() => {
    if (!toast) return;
    const timer = setTimeout(() => setToast(undefined), TOAST_MS);
    return () => clearTimeout(timer);
  }, [toast]);

  const {
    data: doc,
    error,
    revalidate,
  } = useArtifactHtml(core, id, connection, {
    expectedVersions: (overrideMeta ?? initialMeta)?.versions,
    reloadTick,
  });

  useEffect(() => {
    if (doc?.page) recordPageUpdate(core, doc.page);
  }, [core, doc?.page]);

  const meta = overrideMeta ?? doc?.page ?? initialMeta;
  const html = doc?.html;

  useEffect(() => {
    if (html === undefined || paintedOnce) return;
    const timer = setTimeout(() => setPaintedOnce(true), WEB_REVEAL_FALLBACK_MS);
    return () => clearTimeout(timer);
  }, [html, paintedOnce]);

  const handleWebReady = useCallback(() => setPaintedOnce(true), []);
  const painted = html !== undefined && paintedOnce;

  const title = meta?.title ?? initialTitle ?? t('Artifact');
  const shared = meta ? meta.shared : fallbackShare;
  const kept = meta?.life === 'kept' || !!shared;
  const now = minute * 60_000;

  const toggleKeep = async () => {
    if (watchOnly) {
      haptics.warning();
      showToast(t('This phone can only watch this host.'));
      return;
    }
    if (!connection) {
      haptics.warning();
      showToast(t('Not connected to the host.'));
      return;
    }
    if (shared) {
      haptics.warning();
      showToast(t('Stop sharing before letting this artifact go.'));
      return;
    }
    const nextKeep = !kept;
    const previousOverride = overrideMeta;
    haptics.select();
    if (meta) {
      setOverrideMeta(nextKeep ? { ...meta, life: 'kept', at: undefined } : { ...meta, life: 'goes' });
    }
    showToast(nextKeep ? t('Kept') : t('Let go'));
    try {
      await optimisticKeepPage(core, connection, id, nextKeep);
      if (!nextKeep) void revalidate(true);
    } catch (err) {
      setOverrideMeta(previousOverride);
      haptics.failure();
      showToast(problemOf(err));
    }
  };

  const handleShareChange = (nextShare: PageShare | undefined) => {
    setFallbackShare(nextShare);
    recordPageShare(core, id, nextShare);
    if (meta) {
      setOverrideMeta({
        ...meta,
        life: nextShare ? 'kept' : meta.life,
        shared: nextShare,
      });
    }
  };

  const offline = host.status === 'closed' && html === undefined;
  const loading = !offline && !error && (html === undefined || !painted);

  return (
    <Screen>
      <Nav
        title={title}
        end={
          <View style={styles.actions}>
            {meta ? (
              <Pressable
                onPress={() => void toggleKeep()}
                hitSlop={6}
                style={({ pressed }) => [styles.action, shared && styles.actionMuted, pressed && { backgroundColor: colors.active }]}
                accessibilityRole="button"
                accessibilityLabel={keepLabel(meta, now, t)}>
                {kept ? (
                  <Icon name="IconPin" size={18} color={colors.accent} filled />
                ) : (
                  <Icon name="IconTimer" size={18} color={colors.secondary} />
                )}
              </Pressable>
            ) : null}
            <Pressable
              onPress={() => {
                haptics.tap();
                setSharingOpen(true);
              }}
              hitSlop={6}
              style={({ pressed }) => [styles.action, pressed && { backgroundColor: colors.active }]}
              accessibilityRole="button"
              accessibilityLabel={shared ? t('Shared · manage share link') : t('Share artifact')}>
              <Icon name="IconShare" size={18} color={shared ? colors.accent : colors.secondary} />
            </Pressable>
          </View>
        }
      />

      <View style={[styles.stage, { backgroundColor: colors.ground }]}>
        {offline ? (
          <Prompt icon="IconWarning" title={t("Can't reach this host")} detail={host.problem} fill>
            <Button
              title={t('Try again')}
              onPress={() => {
                haptics.tap();
                retry(core);
              }}
              style={styles.retry}
            />
          </Prompt>
        ) : error && html === undefined ? (
          <Prompt icon="IconWarning" title={t("Couldn't load artifact")} detail={error} fill>
            <Button
              title={t('Try again')}
              onPress={() => {
                haptics.tap();
                setReloadTick((tick) => tick + 1);
              }}
              style={styles.retry}
            />
          </Prompt>
        ) : (
          <>
            {html !== undefined ? <ArtifactWebView html={html} ready={painted} onReady={handleWebReady} /> : null}
            {loading ? (
              <View
                pointerEvents="none"
                style={[StyleSheet.absoluteFill, styles.loading, { backgroundColor: colors.ground }]}
                accessibilityLiveRegion="polite">
                <Working />
                <Text style={type.meta}>{t('Loading artifact…')}</Text>
              </View>
            ) : null}
          </>
        )}

        {toast ? (
          <View style={[styles.toastWrap, { bottom: bottom + 8 }]} pointerEvents="none">
            <View style={styles.toast} accessibilityLiveRegion="polite">
              <Text style={styles.toastText}>{toast}</Text>
            </View>
          </View>
        ) : null}
      </View>

      <PageShareSheet
        core={core}
        connection={connection}
        pageId={id}
        title={title}
        share={shared}
        canAct={canAct}
        visible={sharingOpen}
        onClose={() => setSharingOpen(false)}
        onShareChange={handleShareChange}
        onError={showToast}
      />
    </Screen>
  );
}

const makeStyles = (colors: Palette) =>
  StyleSheet.create({
    actions: { flexDirection: 'row', alignItems: 'center' },
    action: { width: 40, height: 40, borderRadius: 20, alignItems: 'center', justifyContent: 'center' },
    actionMuted: { opacity: 0.5 },
    stage: { flex: 1 },
    loading: { alignItems: 'center', justifyContent: 'center', gap: 12 },
    retry: { marginTop: 20, alignSelf: 'stretch' },
    toastWrap: { position: 'absolute', left: 16, right: 16, alignItems: 'center' },
    toast: {
      paddingHorizontal: 14,
      paddingVertical: 9,
      borderRadius: 10,
      borderWidth: 1,
      borderColor: colors.borderStrong,
      backgroundColor: colors.overlay,
    },
    toastText: { fontFamily: fonts.uiMedium, fontSize: 13, color: colors.ink },
  });
