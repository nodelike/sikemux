import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { Pressable, RefreshControl, ScrollView, StyleSheet, Text, TextInput, View } from 'react-native';
import { router, useIsFocused } from 'expo-router';
import type { Device } from '@sikemux/protocol';

import { agentLabel } from '@shared/agents/catalog';
import { ANSWERED, cameOf, headline, NO_CALLS } from '@shared/calls/words';
import { formatAge } from '@shared/lib/format';
import type { AgentShown, PersonCall, ProjectInfo, RecentInfo, SessionInfo } from '@shared/wire.generated';
import { AskerMark } from '@/calls/AskerMark';
import { openCalls, settledCalls } from '@/calls/hostCalls';
import { problem as problemOf } from '@/core/problem';
import type { Snapshot } from '@/core/protocol';
import { Dot, LinePlace, NeedsYou, ShellCount, SubagentCount, TurnMark, Working } from '@/devices/AgentMarks';
import { AwayNote, AwaySheet } from '@/devices/AwaySheet';
import { AgentFace, FacesContext } from '@/devices/Buddy';
import { ChiefMark, CrewContext, useCrewOf } from '@/devices/Crew';
import type { Tab } from '@/devices/DeviceAgents';
import { HostTabs, ProjectTail } from '@/devices/HostContent';
import { AccountHostCard, HostTag } from '@/devices/HostOnboarding';
import { connectionOf, isQuietReconnect, reloadDevices, retry, useAllLive, type Live } from '@/devices/hub';
import { deviceName, type PairedDevice, updateDevice } from '@/devices/paired';
import { hostStatus } from '@/devices/status';
import { useT } from '@/i18n';
import { listPages, rememberPages, type ListedPage } from '@/pages/api';
import { expiryShort, projectNameOf } from '@/pages/life';
import { noteOpenProject } from '@/stash/chats';
import { retryHosts } from '@/account/session';
import { haptics } from '@/ui/haptics';
import { AgentIcon, Icon } from '@/ui/Icon';
import { Row, Rows, SectionLabel } from '@/ui/list';
import { useMinute } from '@/ui/motion';
import { EmptyState } from '@/ui/prompt';
import { useBottomGap } from '@/ui/screen';
import { fonts, keyboardFor, type Palette, translucent, typeFor, useColors, useStyles, useType } from '@/ui/theme';

type HostData = {
  device: PairedDevice;
  name: string;
  live: Live;
  snapshot?: Snapshot;
  online: boolean;
  connecting: boolean;
  stale: boolean;
  statusLine: string;
};

const RECENT_SHOWN = 10;
const PROJECT_RANK: Record<string, number> = { needsYou: 0, atWork: 1 };

function HostRowScope({ snapshot, children }: { snapshot?: Snapshot; children: ReactNode }) {
  const agents = snapshot?.workspace.agents;
  const style = snapshot?.faceStyle;
  const faces = useMemo(
    () => (agents && style ? { faces: Object.fromEntries(agents.map((agent) => [agent.id, agent.face ?? null])), style } : undefined),
    [agents, style],
  );
  const crew = useCrewOf(snapshot);
  return (
    <FacesContext.Provider value={faces}>
      <CrewContext value={crew}>{children}</CrewContext>
    </FacesContext.Provider>
  );
}

/**
 * Unified cross-device Home ("All" mode when 2+ hosts are paired): surfaces needs-you asks, active/working agents,
 * open chats, projects, recent chats, terminals, calls, and artifacts across every paired host with subtle host tags.
 * Cached keptView snapshots render immediately on cold open without blocking behind a connecting wall.
 */
export function UnifiedHome({
  devices,
  accountHosts,
  unpaired,
  watching,
  onSelectHost,
}: {
  devices: PairedDevice[];
  accountHosts: readonly Device[];
  unpaired: readonly Device[];
  watching: boolean;
  onSelectHost: (core: string) => void;
}) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const bottom = useBottomGap();
  const minute = useMinute();
  const now = minute * 60_000;
  const cores = useMemo(() => devices.map((device) => device.core), [devices]);
  const lives = useAllLive(cores, watching);

  const [tab, setTab] = useState<Tab>('agents');
  const [refreshing, setRefreshing] = useState(false);
  const [showAllRecent, setShowAllRecent] = useState(false);
  const [resuming, setResuming] = useState<string>();
  const [resumeNote, setResumeNote] = useState<{ text: string; failed: boolean }>();
  const [snoozing, setSnoozing] = useState<{ core: string; agentId: string }>();
  const [pagesRefresh, setPagesRefresh] = useState(0);

  const hosts: HostData[] = useMemo(
    () =>
      devices.map((device) => {
        const live = lives[device.core] ?? { status: 'connecting' as const };
        const status = hostStatus(live, device, undefined, t);
        const quiet = isQuietReconnect(device.core);
        const showOnline = status.online || (status.stale && quiet);
        const connecting = !showOnline && status.connecting && !status.problem;
        const onAccount = accountHosts.find((host) => host.key === device.core);
        return {
          device,
          name: onAccount?.name || deviceName(device, t),
          live,
          snapshot: live.snapshot,
          online: showOnline,
          connecting,
          stale: !showOnline && !!live.snapshot,
          statusLine: status.line,
        };
      }),
    [devices, lives, accountHosts, t],
  );

  const totalOpenCalls = useMemo(() => hosts.reduce((sum, host) => sum + openCalls(host.snapshot).length, 0), [hosts]);

  const switchTo = (next: Tab) => {
    if (next !== tab) haptics.select();
    setTab(next);
  };

  const refresh = () => {
    setRefreshing(true);
    devices.forEach((device) => retry(device.core));
    retryHosts();
    if (tab === 'pages') setPagesRefresh((n) => n + 1);
    void reloadDevices().finally(() => setRefreshing(false));
  };

  const resumeRecent = async (host: HostData, chat: RecentInfo) => {
    const key = `${host.device.core}:${chat.id}`;
    if (resuming) return;
    if (host.device.access !== 'full') {
      haptics.warning();
      setResumeNote({ text: t('This phone can only watch {host}.', { host: host.name }), failed: false });
      return;
    }
    const connection = connectionOf(host.live);
    if (!connection) {
      haptics.failure();
      setResumeNote({ text: t('Not connected to {host}.', { host: host.name }), failed: true });
      return;
    }
    haptics.tap();
    setResumeNote(undefined);
    setResuming(key);
    try {
      const agentId = await connection.resumeChat(chat.id);
      router.push(`/device/${host.device.core}/chat/${agentId}`);
    } catch (error) {
      haptics.failure();
      setResumeNote({ text: problemOf(error), failed: true });
    } finally {
      setResuming(undefined);
    }
  };

  const openProject = (host: HostData, project: ProjectInfo) => {
    haptics.select();
    noteOpenProject(host.device.core, project.id);
    updateDevice(host.device.core, { project: project.id })
      .then(reloadDevices)
      .catch(() => {});
    onSelectHost(host.device.core);
  };

  // Aggregate cross-host Needs You (open calls + blocked agents without a duplicate call), Working, Agents, Projects, Recent.
  const { needsItems, workingItems, agentItems, projectItems, recentItems, uncachedHosts } = useMemo(() => {
    type NeedItem =
      | { kind: 'call'; key: string; host: HostData; call: PersonCall; raisedAt: number }
      | { kind: 'agent'; key: string; host: HostData; agent: AgentShown };
    type AgentEntry = { key: string; host: HostData; agent: AgentShown; projectName?: string };
    type ProjectEntry = { key: string; host: HostData; project: ProjectInfo; rank: number };
    type RecentEntry = { key: string; host: HostData; chat: RecentInfo; projectName?: string };

    const needs: NeedItem[] = [];
    const working: AgentEntry[] = [];
    const agents: AgentEntry[] = [];
    const projects: ProjectEntry[] = [];
    const recent: RecentEntry[] = [];
    const uncached: HostData[] = [];

    for (const host of hosts) {
      const snapshot = host.snapshot;
      if (!snapshot) {
        uncached.push(host);
        continue;
      }
      const projectById = new Map(snapshot.workspace.projects.map((project) => [project.id, project.name]));
      const calls = openCalls(snapshot);
      const callAgentIds = new Set<string>();
      for (const call of calls) {
        callAgentIds.add(call.asker.agentId);
        needs.push({ kind: 'call', key: `call:${host.device.core}:${call.id}`, host, call, raisedAt: call.raisedAt });
      }

      const needAgentIds = new Set<string>(callAgentIds);
      for (const agent of snapshot.inbox.agents) {
        if (agent.snoozedUntil != null || agent.settledAt != null) continue;
        const pName = agent.project ? projectById.get(agent.project) : undefined;
        const isBlocked = agent.group === 'blocked' || agent.turn?.state === 'needsYou';
        if (isBlocked) {
          if (!callAgentIds.has(agent.agentId)) {
            needAgentIds.add(agent.agentId);
            needs.push({ kind: 'agent', key: `need:${host.device.core}:${agent.agentId}`, host, agent });
          }
          continue;
        }
        const isWorking = agent.turn?.state === 'working' || agent.background;
        if (isWorking) {
          working.push({ key: `work:${host.device.core}:${agent.agentId}`, host, agent, projectName: pName });
        } else {
          agents.push({ key: `agent:${host.device.core}:${agent.agentId}`, host, agent, projectName: pName });
        }
      }

      for (const project of snapshot.workspace.projects) {
        const hasActivity =
          project.chief != null ||
          project.chiefHome != null ||
          (project.agents ?? 0) > 0 ||
          snapshot.sessions.some((s) => s.project === project.id && s.running);
        if (!hasActivity) continue;
        projects.push({
          key: `proj:${host.device.core}:${project.id}`,
          host,
          project,
          rank: PROJECT_RANK[project.standing ?? 'atRest'] ?? 2,
        });
      }

      for (const chat of snapshot.recent) {
        if (chat.agentId) continue;
        recent.push({
          key: `rec:${host.device.core}:${chat.id}`,
          host,
          chat,
          projectName: chat.project ? projectById.get(chat.project) : undefined,
        });
      }
    }

    needs.sort((a, b) => {
      const aTime = a.kind === 'call' ? a.raisedAt : 0;
      const bTime = b.kind === 'call' ? b.raisedAt : 0;
      return bTime - aTime;
    });
    projects.sort((a, b) => a.rank - b.rank);
    recent.sort((a, b) => Number(b.chat.activeAt) - Number(a.chat.activeAt));

    return {
      needsItems: needs,
      workingItems: working,
      agentItems: agents,
      projectItems: projects,
      recentItems: recent,
      uncachedHosts: uncached,
    };
  }, [hosts]);

  const snoozingHost = snoozing ? hosts.find((host) => host.device.core === snoozing.core) : undefined;
  const snoozingShown =
    snoozing && snoozingHost?.snapshot ? snoozingHost.snapshot.inbox.agents.find((agent) => agent.agentId === snoozing.agentId) : undefined;

  const shownRecent = showAllRecent ? recentItems : recentItems.slice(0, RECENT_SHOWN);
  const callProjectName = (host: HostData, call: PersonCall) =>
    host.snapshot?.workspace.projects.find((project) => project.path === call.project)?.name ??
    call.project.split('/').pop() ??
    call.project;

  const renderAgentRow = (host: HostData, agent: AgentShown, projectName?: string, key?: string) => {
    const canHold = host.device.access === 'full';
    const onPress =
      agent.session != null
        ? () => {
            haptics.select();
            onSelectHost(host.device.core);
          }
        : () => router.push(`/device/${host.device.core}/chat/${agent.agentId}`);
    return (
      <HostRowScope key={key ?? `${host.device.core}:${agent.agentId}`} snapshot={host.snapshot}>
        <View style={host.stale ? styles.staleRow : undefined}>
          <Row
            mark={
              agent.chief ? <ChiefMark size={20} /> : <AgentFace agentId={agent.agentId} provider={agent.cli} turn={agent.turn} size={20} />
            }
            title={agent.title}
            name={agent.name}
            place={projectName}
            end={
              <>
                <HostTag name={host.name} />
                {agent.subagents ? <SubagentCount count={agent.subagents} /> : null}
                {agent.tasks ? <ShellCount count={agent.tasks} /> : null}
                {agent.line ? <LinePlace line={agent.line} /> : null}
                <TurnMark turn={agent.turn} now={now} />
              </>
            }
            onPress={onPress}
            onLongPress={canHold ? () => setSnoozing({ core: host.device.core, agentId: agent.agentId }) : undefined}
          />
        </View>
      </HostRowScope>
    );
  };

  return (
    <View style={styles.wrap}>
      <View style={styles.tabsBar}>
        <HostTabs tab={tab} calling={totalOpenCalls} onSwitch={switchTo} />
      </View>
      <ScrollView
        showsVerticalScrollIndicator={false}
        keyboardShouldPersistTaps="handled"
        keyboardDismissMode="on-drag"
        refreshControl={
          <RefreshControl
            refreshing={refreshing}
            onRefresh={refresh}
            tintColor={colors.accent}
            colors={[colors.accent]}
            progressBackgroundColor={colors.raised}
          />
        }
        contentContainerStyle={[styles.scroll, { paddingBottom: bottom + 24 }]}>
        {tab === 'agents' ? (
          <>
            {unpaired.length ? (
              <View style={styles.unpaired}>
                {unpaired.map((host) => (
                  <AccountHostCard key={host.key} host={host} />
                ))}
              </View>
            ) : null}
            <AwayNote />
            {needsItems.length ? (
              <>
                <SectionLabel count={needsItems.length}>{t('Needs you')}</SectionLabel>
                <Rows>
                  {needsItems.map((item) =>
                    item.kind === 'call' ? (
                      <HostRowScope key={item.key} snapshot={item.host.snapshot}>
                        <View style={item.host.stale ? styles.staleRow : undefined}>
                          <Row
                            mark={
                              <AskerMark
                                agentId={item.call.asker.agentId}
                                provider={item.call.asker.cli}
                                chief={item.call.asker.chief}
                                asking
                              />
                            }
                            title={headline(item.call)}
                            place={callProjectName(item.host, item.call)}
                            end={
                              <>
                                <HostTag name={item.host.name} />
                                <Text style={[styles.age, { color: colors.warn }]}>{formatAge(item.call.raisedAt, now, t)}</Text>
                                <NeedsYou />
                              </>
                            }
                            onPress={() => router.push(`/device/${item.host.device.core}/call/${item.call.id}`)}
                          />
                        </View>
                      </HostRowScope>
                    ) : (
                      <HostRowScope key={item.key} snapshot={item.host.snapshot}>
                        <View style={item.host.stale ? styles.staleRow : undefined}>
                          <Row
                            mark={
                              item.agent.chief ? (
                                <ChiefMark size={20} />
                              ) : (
                                <AgentFace agentId={item.agent.agentId} provider={item.agent.cli} turn={item.agent.turn} size={20} />
                              )
                            }
                            title={item.agent.title}
                            name={item.agent.name}
                            place={
                              item.agent.project
                                ? item.host.snapshot?.workspace.projects.find((p) => p.id === item.agent.project)?.name
                                : undefined
                            }
                            end={
                              <>
                                <HostTag name={item.host.name} />
                                <NeedsYou />
                              </>
                            }
                            onPress={() => router.push(`/device/${item.host.device.core}/chat/${item.agent.agentId}`)}
                          />
                        </View>
                      </HostRowScope>
                    ),
                  )}
                </Rows>
              </>
            ) : null}

            {workingItems.length ? (
              <>
                <SectionLabel count={workingItems.length}>{t('Working')}</SectionLabel>
                <Rows>{workingItems.map((item) => renderAgentRow(item.host, item.agent, item.projectName, item.key))}</Rows>
              </>
            ) : null}

            {agentItems.length ? (
              <>
                <SectionLabel count={agentItems.length}>{t('Agents')}</SectionLabel>
                <Rows>{agentItems.map((item) => renderAgentRow(item.host, item.agent, item.projectName, item.key))}</Rows>
              </>
            ) : null}

            {projectItems.length ? (
              <>
                <SectionLabel count={projectItems.length}>{t('Projects')}</SectionLabel>
                <Rows>
                  {projectItems.map(({ key, host, project }) => (
                    <HostRowScope key={key} snapshot={host.snapshot}>
                      <View style={host.stale ? styles.staleRow : undefined}>
                        <Row
                          folder
                          title={project.name}
                          end={
                            <>
                              <HostTag name={host.name} />
                              {host.snapshot ? <ProjectTail snapshot={host.snapshot} project={project} /> : null}
                            </>
                          }
                          onPress={() => openProject(host, project)}
                        />
                      </View>
                    </HostRowScope>
                  ))}
                </Rows>
              </>
            ) : null}

            {recentItems.length ? (
              <>
                <SectionLabel>{t('Recent')}</SectionLabel>
                <Rows>
                  {shownRecent.map(({ key, host, chat, projectName }) => {
                    const resumeKey = `${host.device.core}:${chat.id}`;
                    return (
                      <View key={key} style={host.stale ? styles.staleRow : undefined}>
                        <Row
                          mark={<AgentIcon provider={chat.provider} size={20} />}
                          title={chat.title}
                          place={projectName}
                          end={
                            <>
                              <HostTag name={host.name} />
                              {resuming === resumeKey ? (
                                <Working />
                              ) : (
                                <Text style={styles.age}>{formatAge(Number(chat.activeAt), now, t)}</Text>
                              )}
                            </>
                          }
                          onPress={() => void resumeRecent(host, chat)}
                        />
                      </View>
                    );
                  })}
                  {shownRecent.length < recentItems.length ? (
                    <Pressable
                      onPress={() => setShowAllRecent(true)}
                      style={({ pressed }) => [styles.more, pressed && styles.morePressed]}
                      accessibilityRole="button">
                      <Text style={styles.moreText}>{t('Show {count} more', { count: recentItems.length - shownRecent.length })}</Text>
                    </Pressable>
                  ) : null}
                </Rows>
                {resumeNote ? (
                  <Text style={[styles.note, resumeNote.failed && styles.noteFailed]} accessibilityLiveRegion="polite">
                    {resumeNote.text}
                  </Text>
                ) : null}
              </>
            ) : null}

            {uncachedHosts.map((host) => (
              <Pressable
                key={host.device.core}
                onPress={() => {
                  haptics.tap();
                  if (!host.connecting) retry(host.device.core);
                }}
                accessibilityRole="button"
                style={styles.reaching}>
                {host.connecting ? <Working /> : <Dot color={colors.rest} size={7} hollow />}
                <Text style={styles.reachingText} numberOfLines={1}>
                  {host.connecting ? t('Reaching {host}…', { host: host.name }) : `${host.name} · ${host.statusLine}`}
                </Text>
              </Pressable>
            ))}

            {!needsItems.length && !workingItems.length && !agentItems.length && !recentItems.length && !uncachedHosts.length ? (
              <EmptyState icon="IconAgent" text={t('No agents running.')} />
            ) : null}
          </>
        ) : tab === 'terminals' ? (
          <UnifiedTerminals hosts={hosts} />
        ) : tab === 'calls' ? (
          <UnifiedCalls hosts={hosts} now={now} />
        ) : (
          <UnifiedArtifacts hosts={hosts} now={now} refreshSignal={pagesRefresh} />
        )}
      </ScrollView>
      {snoozingHost ? <AwaySheet core={snoozingHost.device.core} shown={snoozingShown} onClose={() => setSnoozing(undefined)} /> : null}
    </View>
  );
}

function UnifiedTerminals({ hosts }: { hosts: HostData[] }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const type = useType();
  const t = useT();

  const groups = useMemo(() => {
    const map = new Map<string, { host: HostData; session: SessionInfo }[]>();
    for (const host of hosts) {
      if (!host.snapshot) continue;
      for (const session of host.snapshot.sessions) {
        const project = host.snapshot.workspace.projects.find((known) => known.id === session.project)?.name ?? t('Other');
        const list = map.get(project) ?? [];
        list.push({ host, session });
        map.set(project, list);
      }
    }
    return [...map.entries()];
  }, [hosts, t]);

  if (!groups.length) return <EmptyState icon="IconTerminal" text={t('No terminals open.')} />;

  const titleOf = (session: SessionInfo) => {
    if (session.task) return session.task.label;
    if (session.agentName) return session.title ?? agentLabel(session.agentType ?? 'agent');
    return session.agentType ?? t('Terminal');
  };
  const detailOf = (session: SessionInfo) => {
    if (session.task) return session.task.command;
    if (session.running) return t('Running');
    if (session.exit?.signal) return t('stopped by {signal}', { signal: session.exit.signal });
    return session.exit?.code != null ? t('exited {code}', { code: session.exit.code }) : t('exited');
  };

  return (
    <>
      {groups.map(([project, items]) => (
        <View key={project}>
          <SectionLabel>{project}</SectionLabel>
          <Rows>
            {items.map(({ host, session }) => (
              <View key={`${host.device.core}:${session.id}`} style={host.stale ? styles.staleRow : undefined}>
                <Row
                  dim={!session.running}
                  mark={<Icon name="IconTerminal" size={15} color={session.running ? colors.live : colors.tertiary} />}
                  name={session.task ? undefined : session.agentName}
                  title={titleOf(session)}
                  detail={<Text style={type.mono}>{detailOf(session)}</Text>}
                  end={
                    <>
                      <HostTag name={host.name} />
                      {session.running ? session.task ? <Working /> : <View style={styles.liveDot} /> : null}
                    </>
                  }
                />
              </View>
            ))}
          </Rows>
        </View>
      ))}
    </>
  );
}

function UnifiedCalls({ hosts, now }: { hosts: HostData[]; now: number }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();

  const { open, settled } = useMemo(() => {
    const openAll: { host: HostData; call: PersonCall }[] = [];
    const settledAll: { host: HostData; call: PersonCall }[] = [];
    for (const host of hosts) {
      if (!host.snapshot) continue;
      for (const call of openCalls(host.snapshot)) openAll.push({ host, call });
      for (const call of settledCalls(host.snapshot)) settledAll.push({ host, call });
    }
    openAll.sort((a, b) => b.call.raisedAt - a.call.raisedAt);
    settledAll.sort(
      (a, b) => (b.call.outcome?.at ?? b.call.answer?.at ?? b.call.raisedAt) - (a.call.outcome?.at ?? a.call.answer?.at ?? a.call.raisedAt),
    );
    return { open: openAll, settled: settledAll };
  }, [hosts]);

  const projectName = (host: HostData, call: PersonCall) =>
    host.snapshot?.workspace.projects.find((project) => project.path === call.project)?.name ??
    call.project.split('/').pop() ??
    call.project;

  const renderCall = (host: HostData, call: PersonCall, end: ReactNode) => {
    const chatless = !host.snapshot?.chats.some((chat) => chat.agentId === call.asker.agentId);
    return (
      <HostRowScope key={`${host.device.core}:${call.id}`} snapshot={host.snapshot}>
        <View style={host.stale ? styles.staleRow : undefined}>
          <Row
            mark={
              <AskerMark agentId={call.asker.agentId} provider={call.asker.cli} chief={call.asker.chief} asking={call.state === 'open'} />
            }
            title={headline(call)}
            place={call.state === 'open' ? projectName(host, call) : undefined}
            end={end}
            onPress={
              call.state === 'open'
                ? () => router.push(`/device/${host.device.core}/call/${call.id}`)
                : chatless
                  ? undefined
                  : () => router.push(`/device/${host.device.core}/chat/${call.asker.agentId}`)
            }
          />
        </View>
      </HostRowScope>
    );
  };

  return (
    <>
      {open.length ? (
        <Rows style={styles.topGap}>
          {open.map(({ host, call }) =>
            renderCall(
              host,
              call,
              <>
                <HostTag name={host.name} />
                <Text style={[styles.age, { color: colors.warn }]}>{formatAge(call.raisedAt, now, t)}</Text>
              </>,
            ),
          )}
        </Rows>
      ) : (
        <Text style={styles.none}>{t(NO_CALLS)}</Text>
      )}
      {settled.length ? (
        <>
          <SectionLabel>{t(ANSWERED)}</SectionLabel>
          <Rows>
            {settled.map(({ host, call }) =>
              renderCall(
                host,
                call,
                <>
                  <HostTag name={host.name} />
                  <Text style={styles.callEnd} numberOfLines={1}>
                    {cameOf(call, t)}
                  </Text>
                </>,
              ),
            )}
          </Rows>
        </>
      ) : null}
    </>
  );
}

type HostPage = { host: HostData; page: ListedPage };

function UnifiedArtifacts({ hosts, now, refreshSignal }: { hosts: HostData[]; now: number; refreshSignal: number }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const type = useType();
  const t = useT();
  const focused = useIsFocused();
  const [query, setQuery] = useState('');
  const [debounced, setDebounced] = useState('');
  const [searchFocused, setSearchFocused] = useState(false);
  const [items, setItems] = useState<HostPage[]>();
  const requestId = useRef(0);
  const trimmed = query.trim();
  const words = trimmed ? debounced : '';

  useEffect(() => {
    if (!trimmed) return;
    const timer = setTimeout(() => setDebounced(trimmed), 150);
    return () => clearTimeout(timer);
  }, [trimmed]);

  const connectedKey = hosts
    .filter((host) => connectionOf(host.live))
    .map((host) => host.device.core)
    .join(',');

  const hostsRef = useRef(hosts);
  useEffect(() => {
    hostsRef.current = hosts;
  });

  useEffect(() => {
    if (!focused) return;
    const connected = hostsRef.current.filter((host) => connectionOf(host.live));
    const token = (requestId.current += 1);
    if (!connected.length) {
      Promise.resolve().then(() => {
        if (requestId.current === token) setItems([]);
      });
      return;
    }
    Promise.allSettled(
      connected.map(async (host) => {
        const connection = connectionOf(host.live);
        if (!connection) return [] as HostPage[];
        const listed = await listPages(connection, words ? { words } : {});
        rememberPages(host.device.core, listed);
        return listed.map((page) => ({ host, page }));
      }),
    ).then((results) => {
      if (requestId.current !== token) return;
      const merged = results
        .flatMap((result) => (result.status === 'fulfilled' ? result.value : []))
        .sort((a, b) => b.page.shownAt - a.page.shownAt);
      setItems(merged);
    });
  }, [focused, connectedKey, words, refreshSignal]);

  const sections = useMemo(() => {
    const all = items ?? [];
    const shared: HostPage[] = [];
    const expiring: HostPage[] = [];
    const kept: HostPage[] = [];
    for (const entry of all) {
      if (entry.page.shared) shared.push(entry);
      else if (entry.page.life === 'kept') kept.push(entry);
      else expiring.push(entry);
    }
    return [
      { key: 'shared', label: t('Shared'), items: shared },
      { key: 'expiring', label: t('Expiring'), items: expiring },
      { key: 'kept', label: t('Kept'), items: kept },
    ].filter((section) => section.items.length > 0);
  }, [items, t]);

  return (
    <View style={styles.topGap}>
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
      {items === undefined ? (
        <View style={styles.loading}>
          <Working />
          <Text style={type.meta}>{t('Loading artifacts…')}</Text>
        </View>
      ) : !sections.length ? (
        <EmptyState icon={words ? 'IconSearch' : 'IconPresentation'} text={words ? t('No artifacts match.') : t('No artifacts yet.')} />
      ) : (
        sections.map((section) => (
          <View key={section.key}>
            <SectionLabel count={section.items.length}>{section.label}</SectionLabel>
            <Rows>
              {section.items.map(({ host, page }) => {
                const place = host.snapshot ? projectNameOf(host.snapshot, page.project) : undefined;
                const left = expiryShort(page, now, t);
                const kept = page.life === 'kept' || !!page.shared;
                return (
                  <Row
                    key={`${host.device.core}:${page.id}`}
                    mark={<Icon name="IconPresentation" size={16} color={page.shared ? colors.accent : colors.tertiary} />}
                    title={page.title}
                    place={place}
                    detail={formatAge(page.shownAt, now, t)}
                    end={
                      <View style={styles.artifactEnd}>
                        <HostTag name={host.name} />
                        {kept ? (
                          <Icon name="IconPin" size={13} color={colors.accent} filled />
                        ) : left ? (
                          <Text style={styles.age}>{left}</Text>
                        ) : null}
                      </View>
                    }
                    onPress={() => {
                      haptics.tap();
                      router.push({
                        pathname: '/device/[core]/page/[id]',
                        params: { core: host.device.core, id: page.id, title: page.title },
                      });
                    }}
                  />
                );
              })}
            </Rows>
          </View>
        ))
      )}
    </View>
  );
}

const makeStyles = (colors: Palette) => {
  const type = typeFor(colors);
  return StyleSheet.create({
    wrap: { flex: 1 },
    tabsBar: { paddingHorizontal: 16, paddingBottom: 6 },
    scroll: { paddingHorizontal: 16 },
    unpaired: { gap: 10, paddingTop: 6 },
    topGap: { marginTop: 10 },
    staleRow: { opacity: 0.55 },
    age: { fontFamily: fonts.ui, fontSize: 12, color: colors.tertiary, fontVariant: ['tabular-nums'] },
    more: { minHeight: 40, justifyContent: 'center', paddingLeft: 38, paddingRight: 8, borderRadius: 9 },
    morePressed: { backgroundColor: colors.active },
    moreText: { ...type.meta, fontSize: 13 },
    note: { ...type.meta, fontSize: 12.5, paddingHorizontal: 8, paddingTop: 8 },
    noteFailed: { color: colors.danger },
    reaching: { flexDirection: 'row', alignItems: 'center', gap: 9, paddingHorizontal: 8, paddingVertical: 12 },
    reachingText: { ...type.meta, flex: 1 },
    liveDot: { width: 7, height: 7, borderRadius: 4, backgroundColor: colors.live },
    callEnd: { fontFamily: fonts.ui, fontSize: 12.5, color: colors.tertiary, maxWidth: 110 },
    none: { fontFamily: fonts.ui, fontSize: 14, color: colors.tertiary, paddingVertical: 18, paddingHorizontal: 4 },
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
    loading: { flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 10, paddingTop: 48, paddingBottom: 24 },
    artifactEnd: { flexDirection: 'row', alignItems: 'center', gap: 6 },
    sharedBadge: {
      backgroundColor: translucent(colors.accent, 0.12),
    },
  });
};
