import { useAuth } from '@clerk/expo';

import { useFarewell } from '@/account/farewell';
import { useFoldGate } from '@/account/fold';
import { FoldScreen } from '@/account/FoldScreens';
import { Farewell } from '@/account/FarewellScreen';
import { RestoreAccount } from '@/account/RestoreAccount';
import { useAccountStatus } from '@/account/session';
import { Welcome } from '@/account/Welcome';
import { HomeScreen } from '@/devices/HomeScreen';
import { readDevicesAgain, useDevices } from '@/devices/hub';
import { useT } from '@/i18n';
import { Button } from '@/ui/controls';
import { alertFailure, PromptScreen } from '@/ui/prompt';

function Unreadable({ problem }: { problem: string }) {
  const t = useT();
  return (
    <PromptScreen
      icon="IconWarning"
      title={t("Couldn't read your paired hosts")}
      detail={problem}
      actions={
        <Button
          kind="primary"
          title={t('Try again')}
          onPress={() => readDevicesAgain().catch(alertFailure(t("Couldn't read your paired hosts")))}
        />
      }
    />
  );
}

export { Crashed as ErrorBoundary } from '@/ui/Crashed';

export default function Home() {
  const { isSignedIn } = useAuth();
  const { devices, problem } = useDevices();
  const farewell = useFarewell();
  const status = useAccountStatus();
  const gate = useFoldGate();

  if (!isSignedIn) return farewell ? <Farewell reason={farewell} /> : <Welcome />;
  if (gate.kind !== 'open') return <FoldScreen gate={gate} />;
  if (status?.step === 'deleting') return <RestoreAccount deletesAt={status.deletesAt} />;
  if (problem) return <Unreadable problem={problem} />;
  return <HomeScreen devices={devices} />;
}
