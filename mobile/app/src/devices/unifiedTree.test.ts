import { describe, expect, it } from 'vitest';

import type { AgentShown, ProjectInfo, RemoteAgent } from '@shared/wire.generated';
import type { Snapshot } from '@/core/protocol';
import { tree } from '@/devices/tree';
import { buildUnifiedTeams, byStarter, type UnifiedHostRef } from '@/devices/unifiedTree';

function makeProject(overrides: Partial<ProjectInfo> & { id: string; name: string }): ProjectInfo {
  return {
    path: `/work/${overrides.name}`,
    ...overrides,
  } as ProjectInfo;
}

function makeAgent(overrides: Partial<AgentShown> & { agentId: string; title: string }): AgentShown {
  return {
    cli: 'claude',
    status: 'idle',
    group: 'idle',
    label: 'Idle',
    unread: false,
    subagents: 0,
    tasks: 0,
    busy: false,
    failed: false,
    background: false,
    face: null,
    ...overrides,
  } as AgentShown;
}

function makeSnapshot(projects: ProjectInfo[], agents: AgentShown[], remoteAgents: RemoteAgent[] = []): Snapshot {
  return {
    workspace: { projects, agents: [], pinned: [], elsewhere: [] },
    inbox: {
      agents,
      remoteAgents,
      items: [],
      projects: {},
      needs: {},
      needed: 0,
      working: 0,
      waiting: 0,
      agentMessages: {},
    },
    chats: [],
    sessions: [],
    attentions: [],
    recent: [],
    calls: [],
  } as unknown as Snapshot;
}

function makeHost(core: string, name: string, snapshot?: Snapshot): UnifiedHostRef {
  return { core, name, snapshot, stale: false, full: true };
}

describe('buildUnifiedTeams', () => {
  it('orders projects like the desktop tab rail (needsYou -> atWork -> atRest) and nests chief-led trees', () => {
    const swishx = makeProject({ id: 'p-swishx', name: 'swishx', standing: 'atRest', chief: 'c-swishx', agents: 2 });
    const sikemux = makeProject({ id: 'p-sikemux', name: 'sikemux', standing: 'needsYou', chief: 'c-sikemux', agents: 3 });
    const marketingiq = makeProject({ id: 'p-miq', name: 'marketingiq', standing: 'atWork', chief: 'c-miq', agents: 1 });

    const snapshot = makeSnapshot(
      [swishx, sikemux, marketingiq],
      [
        makeAgent({ agentId: 'c-swishx', title: '@Chief', chief: true, project: 'p-swishx' }),
        makeAgent({ agentId: 'a-swish-1', title: 'Pharma Ads', name: 'Nakazato', project: 'p-swishx', lead: 'c-swishx' }),
        makeAgent({ agentId: 'c-sikemux', title: '@Chief', chief: true, project: 'p-sikemux' }),
        makeAgent({ agentId: 'a-sike-1', title: 'Restore Tree', name: 'Tashigi', project: 'p-sikemux', lead: 'c-sikemux' }),
        makeAgent({ agentId: 'a-sike-sub', title: 'iOS Parity', name: 'Zoro', project: 'p-sikemux', lead: 'a-sike-1' }),
        makeAgent({ agentId: 'a-sike-own', title: 'Manual chat', name: 'Luffy', project: 'p-sikemux' }),
        makeAgent({ agentId: 'c-miq', title: '@Chief', chief: true, project: 'p-miq' }),
        makeAgent({ agentId: 'a-miq-1', title: 'Glossy sheet', name: 'Judeau', project: 'p-miq', lead: 'c-miq' }),
      ],
    );

    const { teams } = buildUnifiedTeams([makeHost('throne', 'throne', snapshot)]);

    expect(teams.map((team) => team.project?.name)).toEqual(['sikemux', 'marketingiq', 'swishx']);

    const { led, own } = byStarter(teams[0].items);
    expect(led.map((item) => item.id)).toEqual(['a-sike-1', 'a-sike-sub']);
    expect(own.map((item) => item.id)).toEqual(['a-sike-own']);

    const placed = tree(led, (item) => item, 1, new Set());
    expect(placed.map((entry) => [entry.item.id, entry.depth, entry.open, entry.below])).toEqual([
      ['a-sike-1', 1, true, 1],
      ['a-sike-sub', 2, false, 0],
    ]);
  });

  it('folds multi-host copies sharing identity under the chief owner, keeps most urgent standing, and deduplicates remote workers', () => {
    const throneProj = makeProject({
      id: 'p-throne',
      name: 'sikemux',
      identity: 'github.com/nodelike/sikemux',
      standing: 'atWork',
      chief: 'c-throne',
      agents: 2,
    });
    const templeProj = makeProject({
      id: 'p-temple',
      name: 'sikemux',
      identity: 'github.com/nodelike/sikemux',
      standing: 'needsYou',
      chiefHome: { host: 'throne', hostName: 'throne', agentId: 'c-throne' },
      agents: 1,
    });
    const templeOther = makeProject({ id: 'p-other', name: 'other', standing: 'atWork', chief: 'c-other', agents: 1 });

    const remoteWorker = {
      ...makeAgent({ agentId: 'w-temple', title: 'Remote build', name: 'Sanji', project: 'p-throne', lead: 'c-throne', startedAt: 200 }),
      host: 'temple',
      hostId: 'temple',
      reachable: true,
    } as RemoteAgent;

    const throneSnap = makeSnapshot(
      [throneProj],
      [
        makeAgent({ agentId: 'c-throne', title: '@Chief', chief: true, project: 'p-throne' }),
        makeAgent({ agentId: 'a-throne', title: 'Main work', name: 'Nami', project: 'p-throne', lead: 'c-throne', startedAt: 100 }),
      ],
      [remoteWorker],
    );
    const templeSnap = makeSnapshot(
      [templeOther, templeProj],
      [
        makeAgent({ agentId: 'c-other', title: '@Chief', chief: true, project: 'p-other' }),
        makeAgent({ agentId: 'w-temple', title: 'Remote build', name: 'Sanji', project: 'p-temple', startedAt: 200 }),
      ],
    );

    const { teams } = buildUnifiedTeams([makeHost('throne', 'throne', throneSnap), makeHost('temple', 'temple', templeSnap)]);

    // Folded sikemux inherits needsYou from temple -> ranked ahead of atWork 'other'.
    expect(teams.map((team) => team.project?.name)).toEqual(['sikemux', 'other']);
    expect(teams[0].host?.core).toBe('throne');
    expect(teams[0].chief?.agentId).toBe('c-throne');

    // Remote worker is deduplicated to its live AgentShown on temple while inheriting chief lead from throne's remoteAgents.
    const { led } = byStarter(teams[0].items);
    expect(led.map((item) => [item.id, item.host.core, Boolean(item.agent), Boolean(item.worker)])).toEqual([
      ['a-throne', 'throne', true, false],
      ['w-temple', 'temple', true, false],
    ]);
  });

  it('keeps settled leads dimmed while their team works and separates idle snoozed agents', () => {
    const proj = makeProject({ id: 'p-1', name: 'sikemux', standing: 'atWork', chief: 'c-1', agents: 3 });
    const snapshot = makeSnapshot(
      [proj],
      [
        makeAgent({ agentId: 'c-1', title: '@Chief', chief: true, project: 'p-1' }),
        makeAgent({ agentId: 'a-lead', title: 'Settled lead', project: 'p-1', lead: 'c-1', settledAt: 1000 }),
        makeAgent({ agentId: 'a-child', title: 'Active child', project: 'p-1', lead: 'a-lead' }),
        makeAgent({ agentId: 'a-snoozed', title: 'Snoozed agent', project: 'p-1', lead: 'c-1', snoozedUntil: 999999999 }),
      ],
    );

    const { teams, snoozed } = buildUnifiedTeams([makeHost('throne', 'throne', snapshot)]);
    expect(teams[0].items.map((item) => item.id)).toEqual(['a-lead', 'a-child']);
    expect(snoozed.map((item) => item.id)).toEqual(['a-snoozed']);
  });
});
