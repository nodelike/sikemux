import { useState } from 'react';
import { Animated, Pressable, StyleSheet, View } from 'react-native';
import { router, useLocalSearchParams } from 'expo-router';

import type { Tab } from '@/devices/DeviceAgents';
import { ForgetSheet } from '@/devices/ForgetSheet';
import { HostBody, HostTitle } from '@/devices/HostContent';
import { useDevices, useHostStatus, useLive, useQuietReconnect } from '@/devices/hub';
import { deviceName } from '@/devices/paired';
import { projectOf } from '@/devices/words';
import { useT } from '@/i18n';
import { IconButton } from '@/ui/controls';
import { haptics } from '@/ui/haptics';
import { Icon } from '@/ui/Icon';
import { Nav, Screen } from '@/ui/screen';
import { useColors, useStyles } from '@/ui/theme';

export { Crashed as ErrorBoundary } from '@/ui/Crashed';

export default function Device() {
  const colors = useColors();
  const styles = useStyles(makeStyles);
  const t = useT();
  const { core, tab: linkedTab } = useLocalSearchParams<{ core: string; tab?: Tab }>();
  const { devices } = useDevices();
  const device = devices.find((known) => known.core === core);
  const live = useLive(core);
  const status = useHostStatus(core);
  const quietReconnect = useQuietReconnect(core);
  const showOnline = status.online || (status.stale && quietReconnect);
  const snapshot = live.snapshot;
  const scope = snapshot?.workspace.projects.find((project) => project.id === device?.project);
  const starts = device?.access === 'full' && status.online;
  const [picking, setPicking] = useState(false);
  const [options, setOptions] = useState(false);
  const [searching, setSearching] = useState(false);
  const [scrolled] = useState(() => new Animated.Value(0));
  const [headHeight, setHeadHeight] = useState(0);
  const titleShown = scrolled.interpolate({ inputRange: [headHeight - 48, headHeight - 12], outputRange: [0, 1], extrapolate: 'clamp' });
  const hostName = device ? deviceName(device, t) : t('Host');
  const projectLabel = scope?.name ?? t('All projects');
  const providers = [
    ...new Set([
      ...(snapshot?.chats.filter((chat) => !scope || projectOf(snapshot, chat.agentId) === scope.id).map((chat) => chat.provider) ?? []),
      ...(snapshot?.recent.filter((chat) => !scope || chat.project === scope.id).map((chat) => chat.provider) ?? []),
    ]),
  ];
  const pickable = !!snapshot && !status.unpaired && (snapshot.workspace.projects.length > 0 || providers.length > 1);

  return (
    <Screen>
      <Nav
        title={
          <HostTitle
            name={hostName}
            online={showOnline}
            project={snapshot ? projectLabel : undefined}
            shown={titleShown}
            onPick={pickable ? () => setPicking(true) : undefined}
          />
        }
        end={
          device ? (
            <View style={styles.navEnd}>
              {snapshot && status.online && !searching ? (
                <IconButton
                  name="IconSearch"
                  label={t('Search chats')}
                  onPress={() => {
                    haptics.tap();
                    setSearching(true);
                  }}
                />
              ) : null}
              {snapshot && starts ? (
                <Pressable
                  onPress={() => {
                    haptics.tap();
                    router.push(scope ? `/device/${core}/new?project=${encodeURIComponent(scope.id)}` : `/device/${core}/new`);
                  }}
                  hitSlop={6}
                  style={({ pressed }) => [styles.navButton, pressed && { opacity: 0.6 }]}
                  accessibilityRole="button"
                  accessibilityLabel={t('New chat')}>
                  <Icon name="IconPlus" size={20} color={colors.ink} />
                </Pressable>
              ) : null}
              <IconButton name="IconMore" label={t('Options')} onPress={() => setOptions(true)} />
            </View>
          ) : null
        }
      />
      {device ? <ForgetSheet device={device} visible={options} onClose={() => setOptions(false)} /> : null}
      <HostBody
        core={core}
        linkedTab={linkedTab}
        searching={searching}
        onCloseSearch={() => setSearching(false)}
        picking={picking}
        onOpenPick={() => setPicking(true)}
        onClosePick={() => setPicking(false)}
        scrolled={scrolled}
        onHeadHeight={setHeadHeight}
      />
    </Screen>
  );
}

const makeStyles = () =>
  StyleSheet.create({
    navEnd: { flexDirection: 'row', alignItems: 'center' },
    navButton: { width: 44, height: 44, alignItems: 'center', justifyContent: 'center' },
  });
