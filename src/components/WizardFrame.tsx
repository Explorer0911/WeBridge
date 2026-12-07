import type { ReactNode } from "react";

export function WizardFrame({
  step, totalSteps = 5, title, children, footer, onSkip, channelBadge,
}: {
  step: number;
  totalSteps?: number;
  title: string;
  children: ReactNode;
  footer: ReactNode;
  onSkip?: () => void;
  channelBadge?: ReactNode;
}) {
  return (
    <main className="onboarding-shell">
      <section className="onboarding-page" aria-labelledby="onboarding-title">
        <header className="wb-guide-header">
          <div className="onboarding-step">{step} / {totalSteps}{channelBadge}</div>
          {onSkip && <button type="button" className="ghost wb-btn-sm" onClick={onSkip}>跳过，直接进入主界面</button>}
        </header>
        <h1 id="onboarding-title">{title}</h1>
        <div className="onboarding-body">{children}</div>
        <div className="onboarding-footer">{footer}</div>
      </section>
    </main>
  );
}
