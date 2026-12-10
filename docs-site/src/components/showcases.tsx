import { AGENTS, CONNECTOR_GROUPS, REMOTE_MCP_SERVERS, type FaqItem } from "@/lib/catalog";
import { BrandMark } from "./brand-mark";

export function AgentGrid({ caption = "Each agent" }: { caption?: string }) {
  return (
    <figure className="show show-agents">
      <figcaption>{caption}</figcaption>
      <div className="show-grid">
        {AGENTS.map((agent) => (
          <a key={agent.mark} className="show-cell" href={agent.url}>
            <BrandMark name={agent.mark} size={20} />
            <b>{agent.name}</b>
            <span>{agent.maker}</span>
          </a>
        ))}
      </div>
    </figure>
  );
}

export function ConnectorGrid({ caption = "Built-in connectors, by category" }: { caption?: string }) {
  return (
    <figure className="show show-conn">
      <figcaption>{caption}</figcaption>
      {CONNECTOR_GROUPS.map((group) => (
        <div key={group.category} className="show-row">
          <p>{group.category}</p>
          <div className="show-grid">
            {group.items.map((item) =>
              item.href ? (
                <a key={item.mark} className="show-cell" href={item.href}>
                  <BrandMark name={item.mark} size={20} />
                  <b>{item.name}</b>
                </a>
              ) : (
                <span key={item.mark} className="show-cell">
                  <BrandMark name={item.mark} size={20} />
                  <b>{item.name}</b>
                </span>
              ),
            )}
          </div>
        </div>
      ))}
    </figure>
  );
}

export function RemoteMcpWall({ caption = "22 remote MCP servers, one click each" }: { caption?: string }) {
  return (
    <figure className="show show-mcp">
      <figcaption>{caption}</figcaption>
      <div className="show-grid">
        {REMOTE_MCP_SERVERS.map((server) => (
          <span key={server.mark} className="show-cell">
            <BrandMark name={server.mark} size={17} />
            <b>{server.name}</b>
          </span>
        ))}
      </div>
    </figure>
  );
}

export function FaqList({ items, heading }: { items: FaqItem[]; heading?: string }) {
  return (
    <section className="faq-block" aria-label={heading ?? "Frequently asked questions"}>
      {heading && <h2 id="faq">{heading}</h2>}
      <dl className="faq-list">
        {items.map((item) => (
          <div key={item.question} className="faq-item">
            <dt>{item.question}</dt>
            <dd>{item.answer}</dd>
          </div>
        ))}
      </dl>
    </section>
  );
}
