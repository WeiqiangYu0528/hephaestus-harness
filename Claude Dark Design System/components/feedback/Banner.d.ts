/** Verdict strip under a demo: tinted fill, matching 1px border, bold 13px text in the status colour. */
export interface BannerProps {
  tone?: 'good' | 'bad';
  /** render nothing when false — the demo's pre-run state */
  show?: boolean;
  children?: React.ReactNode;
}
export function Banner(props: BannerProps): JSX.Element;
