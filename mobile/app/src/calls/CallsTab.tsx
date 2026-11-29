import { memo, useMemo } from 'react';
import { StyleSheet, Text, View } from 'react-native';
import { router } from 'expo-router';

import { formatAge } from '@shared/lib/format';
import { headline, NO_CALLS } from '@shared/calls/words';
import { useT } from '@/i18n';
import type { PersonCall, ProjectInfo } from '@shared/wire.generated';
import type { Snapshot } from '@/core/protocol';
import { AskerMark } from '@/calls/AskerMark';
import { openCalls } from '@/calls/hostCalls';
import { Icon } from '@/ui/Icon';
import { Row, Rows } from '@/ui/list';
import { useMinute } from '@/ui/motion';
import { EmptyState } from '@/ui/prompt';
import { fonts, type Palette, useColors, useStyles } from '@/ui/theme';

/**
 * Open calls a host puts to the person, in the project in view or in every project: each its question with the project
 * and how long it has waited. Tapping opens the call to answer it.
 */
export const CallsTab = memo(function CallsTab({ core, snapshot, scope }: { core: string; snapshot: Snapshot; scope?: ProjectInfo }) {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const minute = useMinute();
  const t = useT();
  const open = useMemo(() => openCalls(snapshot, scope), [snapshot, scope]);
  const projectsByPath = useMemo(
    () => new Map(snapshot.workspace.projects.map((project) => [project.path, project.name])),
    [snapshot.workspace.projects],
  );
  const projectName = (call: PersonCall) => projectsByPath.get(call.project) ?? call.project.split('/').pop() ?? call.project;

  if (!open.length) {
    return <EmptyState icon="IconMessage" text={t(NO_CALLS)} />;
  }

  return (
    <Rows style={styles.open}>
      {open.map((call) => (
        <Row
          key={call.id}
          mark={<AskerMark agentId={call.asker.agentId} provider={call.asker.cli} chief={call.asker.chief} asking />}
          title={headline(call)}
          end={
            <>
              <View style={styles.project}>
                <Icon name="IconFolder" size={11} color={colors.live} />
                <Text style={styles.end} numberOfLines={1}>
                  {projectName(call)}
                </Text>
              </View>
              <Text style={[styles.end, { color: colors.warn }]}>{formatAge(call.raisedAt, minute * 60_000, t)}</Text>
            </>
          }
          onPress={() => router.push(`/device/${core}/call/${call.id}`)}
        />
      ))}
    </Rows>
  );
});

const makeStyles = (colors: Palette) => {
  return StyleSheet.create({
    open: { marginTop: 10 },
    end: { fontFamily: fonts.ui, fontSize: 12.5, color: colors.tertiary, fontVariant: ['tabular-nums'], maxWidth: 140 },
    project: { flexDirection: 'row', alignItems: 'center', gap: 4 },
  });
};
