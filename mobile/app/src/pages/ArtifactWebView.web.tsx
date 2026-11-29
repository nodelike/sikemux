import { StyleSheet, View } from 'react-native';

import { useColors } from '@/ui/theme';

export function ArtifactWebView({ html, ready, onReady }: { html: string; ready: boolean; onReady: () => void }) {
  const colors = useColors();
  return (
    <View style={[styles.wrap, { backgroundColor: colors.ground }]}>
      <iframe
        srcDoc={html}
        sandbox="allow-scripts"
        onLoad={onReady}
        style={{
          flex: 1,
          width: '100%',
          height: '100%',
          border: 0,
          backgroundColor: colors.ground,
          opacity: ready ? 1 : 0,
        }}
      />
    </View>
  );
}

const styles = StyleSheet.create({
  wrap: { flex: 1 },
});
