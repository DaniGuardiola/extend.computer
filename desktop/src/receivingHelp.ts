/** What to do on a device that says it isn't accepting connections. */
export function receivingHelp(name: string, platform?: string) {
  // Linux has no app window or switch; the command names what is missing.
  return platform?.toLowerCase() === "linux"
    ? `Run “extend-receiver status” on ${name} to see why.`
    : `Open extend.computer on ${name} and turn on Allow connections.`;
}
