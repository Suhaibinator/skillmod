import type { Metadata } from "next";

import "./globals.css";

export const metadata: Metadata = {
  title: "skillmod · Workspace Manager",
  description: "Manage Git-backed skills from your local skillmod workspace.",
};

export default function RootLayout({ children }: Readonly<{ children: React.ReactNode }>) {
  return (
    <html lang="en">
      <body>{children}</body>
    </html>
  );
}
