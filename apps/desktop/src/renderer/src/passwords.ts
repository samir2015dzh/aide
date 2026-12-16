/**
 * Whether the new password typed again already differs from the first (工单 #291 #41): said as it is typed, not only
 * on Save. Not while the second is still a start of the first; once it is as long, it must be the same.
 */
export function againDiffers(password: string, again: string): boolean {
  if (again === "") return false;
  return again.length >= password.length ? again !== password : !password.startsWith(again);
}
