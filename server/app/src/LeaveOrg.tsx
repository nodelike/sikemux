import type { Org } from "@sikemux/protocol";

import { problemText } from "./api.ts";
import { useClient } from "./client.ts";
import { Confirm, useAction, useToast } from "./kit/index.ts";

export function LeaveOrg({
  org,
  onCancel,
  onLeft,
}: {
  org: Org;
  onCancel: () => void;
  onLeft: () => Promise<void>;
}) {
  const client = useClient();
  const say = useToast();
  const action = useAction();
  return (
    <Confirm
      danger
      title={`Leave ${org.name}?`}
      busy={action.busy}
      problem={action.problem}
      label="Leave org"
      onCancel={onCancel}
      onConfirm={() =>
        void action.run(
          async () => {
            await (await client("leave the org")).leaveOrg(org.id);
            say(`You left ${org.name}`);
            await onLeft();
          },
          (error) => `${problemText(error)} You are still in it.`,
        )
      }
    >
      <p>
        You give up your seat at once, and need a new invite to come back. Your
        hosts and your account stay yours.
      </p>
      {org.role === "owner" ? (
        <p>
          If you pay for its Team plan, the plan ends when this period does.
        </p>
      ) : null}
    </Confirm>
  );
}
