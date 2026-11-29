import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Pressable, StyleSheet, Text, TextInput, View } from 'react-native';
import { router, useIsFocused } from 'expo-router';

import { formatAge } from '@shared/lib/format';
import type { ProjectInfo } from '@shared/wire.generated';
import { problem as problemOf } from '@/core/problem';
import type { Snapshot } from '@/core/protocol';
import { Working } from '@/devices/AgentMarks';
import { connectionOf, useLive } from '@/devices/hub';
import { useT } from '@/i18n';
import { Chip } from '@/ui/controls';
import { haptics } from '@/ui/haptics';
import { Icon } from '@/ui/Icon';
import { Row, Rows, SectionLabel } from '@/ui/list';
import { useMinute } from '@/ui/motion';
import { EmptyState } from '@/ui/prompt';
import { fonts, keyboardFor, type Palette, translucent, useColors, useStyles, useType } from '@/ui/theme';
import { listPages, rememberPages, usePagesRevision, type ListedPage } from './api';
import { expiryShort, projectNameOf } from './life';

const SEARCH_REST_MS = 150;

function agentHandle(agent: string | undefined): string | undefined {
  const trimmed = agent?.trim();
  if (!trimmed) return undefined;
  return trimmed.startsWith('@') ? trimmed.slice(1) : trimmed;
}

export function PagesTab({
  core,
  snapshot,
  scope,
  refreshSignal,
  onRefreshingChange,
}: {
  core: string;
  snapshot: Snapshot;
  scope?: ProjectInfo;
  refreshSignal: number;
  onRefreshingChange?: (refreshing: boolean) => void;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const type = useType();
  const t = useT();
  const live = useLive(core);
  const connection = connectionOf(live);
  const focused = useIsFocused();
  const minute = useMinute();
  const revision = usePagesRevision(core);

  const [query, setQuery] = useState('');
  const [debouncedWords, setDebouncedWords] = useState('');
  const [searchFocused, setSearchFocused] = useState(false);
  const [pages, setPages] = useState<ListedPage[]>();
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string>();
  const [retryTick, setRetryTick] = useState(0);
  const requestId = useRef(0);
  const lastRefreshSignal = useRef(refreshSignal);
  const trimmedQuery = query.trim();
  const words = trimmedQuery ? debouncedWords : '';

  useEffect(() => {
    if (!trimmedQuery) return;
    const timer = setTimeout(() => setDebouncedWords(trimmedQuery), SEARCH_REST_MS);
    return () => clearTimeout(timer);
  }, [trimmedQuery]);

  const load = useCallback(
    (pulling: boolean) => {
      if (!connection) return;
      const token = (requestId.current += 1);
      if (pulling) onRefreshingChange?.(true);
      else setLoading(true);
      setError(undefined);
      const params = {
        ...(scope ? { project: scope.path } : {}),
        ...(words ? { words } : {}),
      };
      listPages(connection, params)
        .then((listed) => {
          if (requestId.current !== token) return;
          rememberPages(core, listed);
          setPages(listed);
          setError(undefined);
        })
        .catch((err: unknown) => {
          if (requestId.current !== token) return;
          setError(problemOf(err));
        })
        .finally(() => {
          if (requestId.current !== token) return;
          setLoading(false);
          onRefreshingChange?.(false);
        });
    },
    [connection, core, onRefreshingChange, scope, words],
  );

  useEffect(() => {
    if (!focused || !connection) return;
    const pulling = refreshSignal !== lastRefreshSignal.current;
    lastRefreshSignal.current = refreshSignal;
    load(pulling);
  }, [focused, connection, load, revision, refreshSignal, retryTick]);

  const now = minute * 60_000;
  const sections = useMemo(() => {
    const items = pages ?? [];
    const shared: ListedPage[] = [];
    const expiring: ListedPage[] = [];
    const kept: ListedPage[] = [];
    for (const page of items) {
      if (page.shared) shared.push(page);
      else if (page.life === 'kept') kept.push(page);
      else expiring.push(page);
    }
    return [
      { key: 'shared', label: t('Shared'), items: shared },
      { key: 'expiring', label: t('Expiring'), items: expiring },
      { key: 'kept', label: t('Kept'), items: kept },
    ].filter((section) => section.items.length > 0);
  }, [pages, t]);

  const openPage = (page: ListedPage) => {
    haptics.tap();
    router.push({
      pathname: '/device/[core]/page/[id]',
      params: { core, id: page.id, title: page.title },
    });
  };

  const renderRow = (page: ListedPage) => {
    const place = scope ? undefined : projectNameOf(snapshot, page.project);
    const left = expiryShort(page, now, t);
    const kept = page.life === 'kept' || !!page.shared;
    return (
      <Row
        key={page.id}
        mark={<Icon name="IconPresentation" size={16} color={page.shared ? colors.accent : colors.tertiary} />}
        title={page.title}
        place={place}
        detail={formatAge(page.shownAt, now, t)}
        name={agentHandle(page.agent)}
        end={
          <View style={styles.rowEnd}>
            {page.shared ? (
              <View style={styles.sharedBadge} accessible accessibilityLabel={t('Shared')}>
                <Icon name="IconLink" size={10} color={colors.accent} />
                <Text style={styles.sharedText}>{t('Shared')}</Text>
              </View>
            ) : null}
            {kept ? (
              <View accessible accessibilityLabel={t('Kept')}>
                <Icon name="IconPin" size={13} color={colors.accent} filled />
              </View>
            ) : (
              <View style={styles.timer} accessible accessibilityLabel={left ? t('Goes in {left}', { left }) : t('Expiring')}>
                <Icon name="IconTimer" size={12} color={colors.tertiary} />
                {left ? <Text style={styles.timerText}>{left}</Text> : null}
              </View>
            )}
          </View>
        }
        onPress={() => openPage(page)}
      />
    );
  };

  return (
    <View style={styles.wrap}>
      <View style={[styles.search, searchFocused && styles.searchFocused]}>
        <Icon name="IconSearch" size={15} color={colors.tertiary} />
        <TextInput
          value={query}
          onChangeText={setQuery}
          placeholder={t('Find an artifact…')}
          placeholderTextColor={colors.tertiary}
          style={styles.searchInput}
          autoCorrect={false}
          autoCapitalize="none"
          keyboardAppearance={keyboardFor(colors)}
          returnKeyType="search"
          onFocus={() => setSearchFocused(true)}
          onBlur={() => setSearchFocused(false)}
          accessibilityLabel={t('Search artifacts')}
        />
        {query ? (
          <Pressable
            onPress={() => setQuery('')}
            hitSlop={8}
            accessibilityRole="button"
            accessibilityLabel={t('Clear search')}
            style={styles.clear}>
            <Icon name="IconClose" size={13} color={colors.tertiary} />
          </Pressable>
        ) : null}
      </View>

      {error && !pages?.length ? (
        <View style={styles.state}>
          <EmptyState icon="IconWarning" text={error} />
          <View style={styles.retry}>
            <Chip title={t('Try again')} onPress={() => setRetryTick((tick) => tick + 1)} />
          </View>
        </View>
      ) : pages === undefined && (loading || !connection) ? (
        <View style={styles.loading} accessibilityLiveRegion="polite">
          <Working />
          <Text style={type.meta}>{t('Loading artifacts…')}</Text>
        </View>
      ) : !sections.length ? (
        <EmptyState
          icon={words ? 'IconSearch' : 'IconPresentation'}
          text={
            words ? t('No artifacts match.') : scope ? t('No artifacts in {project}.', { project: scope.name }) : t('No artifacts yet.')
          }
        />
      ) : (
        <>
          {error ? <Text style={styles.errorLine}>{error}</Text> : null}
          {sections.map((section) => (
            <View key={section.key}>
              <SectionLabel count={section.items.length}>{section.label}</SectionLabel>
              <Rows>{section.items.map(renderRow)}</Rows>
            </View>
          ))}
        </>
      )}
    </View>
  );
}

const makeStyles = (colors: Palette) =>
  StyleSheet.create({
    wrap: { paddingTop: 10 },
    search: {
      flexDirection: 'row',
      alignItems: 'center',
      gap: 8,
      height: 38,
      paddingHorizontal: 11,
      borderRadius: 10,
      borderWidth: 1,
      borderColor: colors.border,
      backgroundColor: colors.sunken,
    },
    searchFocused: { borderColor: colors.borderSelected },
    searchInput: { flex: 1, fontFamily: fonts.ui, fontSize: 14.5, color: colors.ink, paddingVertical: 0 },
    clear: { width: 22, height: 22, alignItems: 'center', justifyContent: 'center' },
    loading: {
      flexDirection: 'row',
      alignItems: 'center',
      justifyContent: 'center',
      gap: 10,
      paddingTop: 52,
      paddingBottom: 24,
    },
    state: { alignItems: 'center' },
    retry: { marginTop: 12 },
    errorLine: { fontFamily: fonts.ui, fontSize: 12.5, color: colors.danger, paddingHorizontal: 8, paddingTop: 10 },
    rowEnd: { flexDirection: 'row', alignItems: 'center', gap: 6 },
    sharedBadge: {
      flexDirection: 'row',
      alignItems: 'center',
      gap: 4,
      paddingHorizontal: 6,
      paddingVertical: 2,
      borderRadius: 6,
      borderWidth: 1,
      borderColor: colors.borderSelected,
      backgroundColor: translucent(colors.accent, 0.12),
    },
    sharedText: { fontFamily: fonts.uiMedium, fontSize: 10.5, color: colors.accent },
    timer: { flexDirection: 'row', alignItems: 'center', gap: 3 },
    timerText: { fontFamily: fonts.ui, fontSize: 11.5, color: colors.tertiary, fontVariant: ['tabular-nums'] },
  });
