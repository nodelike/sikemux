import { memo, type ReactNode } from 'react';
import { StyleSheet, View } from 'react-native';

/**
 * Keeps a tab or host pane mounted at its full layout size while hidden so switching panes is a pure
 * opacity/z-index flip with zero Yoga relayout, zero context fan-out, and zero FlashList cell teardown.
 */
export const StackedPane = memo(function StackedPane({ active, children }: { active: boolean; children: ReactNode }) {
  return (
    <View
      collapsable={false}
      pointerEvents={active ? 'auto' : 'none'}
      accessibilityElementsHidden={!active}
      importantForAccessibility={active ? 'auto' : 'no-hide-descendants'}
      style={active ? ACTIVE_STYLE : HIDDEN_STYLE}>
      {children}
    </View>
  );
});

const styles = StyleSheet.create({
  pane: { position: 'absolute', top: 0, right: 0, bottom: 0, left: 0 },
  active: { opacity: 1, zIndex: 1 },
  hidden: { opacity: 0, zIndex: 0 },
});

const ACTIVE_STYLE = [styles.pane, styles.active];
const HIDDEN_STYLE = [styles.pane, styles.hidden];
